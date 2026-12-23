pub mod ocr;
pub mod translate;

use std::{path::Path, sync::Arc};

use mod_model_hub::{ModelAssetId, ModelHubHandle};
use nookim_sdk::{
    Action, ActionOutcome, Capability, DualPaneData, McpExposurePolicy, ModuleContext,
    ModuleError, ModuleManifest, ModuleResult, NookimModule, Payload, QueryContext, QueryHit,
    RowSignal, SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};

pub use crate::ocr::{
    OcrBox, OcrEngine, OcrLine, OcrOutput, PixelBox, ctc_greedy_decode, extract_det_boxes,
    merge_ocr_lines, parse_charset_metadata, preprocess_det, preprocess_rec,
};
pub use crate::translate::{
    TargetLang, TranslateWorker, TranslateWorkerStatus, build_llama_server_args,
    build_translate_messages, detect_target_lang,
};

pub const OCR_TRANSLATE_MODULE_ID: &str = "builtin.ocr_translate";
pub const OCR_TRANSLATE_SURFACE_ID: &str = "ocr_translate.main";

const MANIFEST: ModuleManifest = ModuleManifest {
    id: OCR_TRANSLATE_MODULE_ID,
    name: "本地识字与翻译",
    icon: "scan-text",
    triggers: &["ocr", "识字", "fy", "fanyi", "翻译"],
    capabilities: &[Capability::Ocr, Capability::Translate],
    required_permissions: &[],
    supported_os: SupportedOs::All,
    default_enabled: true,
    core_locked: false,
    mcp_policy: McpExposurePolicy::Disabled,
};

#[derive(Clone)]
pub struct OcrTranslateHandle {
    ocr: Arc<OcrEngine>,
    worker: Arc<TranslateWorker>,
}

impl OcrTranslateHandle {
    pub fn new(hub: ModelHubHandle, idle_unload_secs: u64) -> Self {
        Self {
            ocr: Arc::new(OcrEngine::new()),
            worker: Arc::new(TranslateWorker::new(hub, idle_unload_secs)),
        }
    }

    pub fn hub(&self) -> &ModelHubHandle {
        self.worker.hub()
    }

    pub fn set_idle_unload_secs(&self, secs: u64) {
        self.worker.set_idle_unload_secs(secs);
    }

    pub fn set_translate_tier(&self, tier: ModelAssetId) {
        self.worker.set_translate_tier(tier);
    }

    pub fn translate_tier(&self) -> ModelAssetId {
        self.worker.translate_tier()
    }

    pub fn recognize_image_bytes(&self, bytes: &[u8]) -> Result<OcrOutput, String> {
        self.ocr.recognize_image_bytes(self.worker.hub(), bytes)
    }

    pub fn recognize_image_file(&self, path: &Path) -> Result<OcrOutput, String> {
        self.ocr.recognize_image_file(self.worker.hub(), path)
    }

    pub fn translate_text(&self, text: &str, target: TargetLang) -> Result<String, String> {
        self.worker.translate_text(text, target)
    }

    pub fn ocr_and_translate_png(
        &self,
        png_bytes: &[u8],
        target: TargetLang,
    ) -> Result<(OcrOutput, String), String> {
        let ocr = self.recognize_image_bytes(png_bytes)?;
        let translated = if ocr.full_text.trim().is_empty() {
            String::new()
        } else {
            self.translate_text(&ocr.full_text, target)?
        };
        Ok((ocr, translated))
    }

    pub fn shutdown_worker(&self) {
        self.worker.shutdown();
    }

    pub fn worker_status(&self) -> TranslateWorkerStatus {
        self.worker.worker_status()
    }
}

pub struct OcrTranslateModule {
    handle: OcrTranslateHandle,
}

impl OcrTranslateModule {
    pub fn new(handle: OcrTranslateHandle) -> Self {
        Self { handle }
    }

    pub fn handle(&self) -> &OcrTranslateHandle {
        &self.handle
    }

    fn status_summary(&self) -> String {
        match self.handle.worker_status() {
            TranslateWorkerStatus::Stopped => "离线引擎待机（按需启动）".into(),
            TranslateWorkerStatus::Starting => "正在启动本地翻译引擎…".into(),
            TranslateWorkerStatus::Ready { port, backend } => {
                format!("本地翻译已就绪（{backend} · 127.0.0.1:{port}）")
            }
            TranslateWorkerStatus::MissingModel => "缺少翻译模型，请在模型中心下载".into(),
            TranslateWorkerStatus::MissingRuntime => "缺少 llama-server 运行时".into(),
            TranslateWorkerStatus::Error(msg) => format!("翻译引擎异常：{msg}"),
        }
    }

    fn build_surface(&self, left: String, right: String, diagnostic: Option<String>) -> UiSurfaceHandle {
        UiSurfaceHandle::new(
            OCR_TRANSLATE_MODULE_ID,
            OCR_TRANSLATE_SURFACE_ID,
            UiSurfaceSpec::DualPane(DualPaneData {
                left_label: "原文 / 识别文本".into(),
                left_content: left,
                right_label: "本地译文".into(),
                right_content: right,
                diagnostic: diagnostic.or_else(|| Some(self.status_summary())),
            }),
        )
    }
}

impl NookimModule for OcrTranslateModule {
    fn manifest(&self) -> &ModuleManifest {
        &MANIFEST
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let trimmed = input.raw_input.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let lower = trimmed.to_ascii_lowercase();

        if lower == "ocr" || trimmed == "识字" {
            return vec![QueryHit {
                module_id: OCR_TRANSLATE_MODULE_ID.into(),
                id: "ocr_translate.open_ocr".into(),
                icon: "scan-text".into(),
                icon_image: None,
                title: "本地识字与翻译".into(),
                meta: Some("离线 PP-OCRv5 · 隐私不出本机".into()),
                inline_answer: None,
                score: 960,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "open_surface".into(),
                    label: "打开面板".into(),
                    icon: "scan-text".into(),
                    shortcut: Some("↵".into()),
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            }];
        }

        if lower == "fy" || lower == "fanyi" || trimmed == "翻译" {
            return vec![QueryHit {
                module_id: OCR_TRANSLATE_MODULE_ID.into(),
                id: "ocr_translate.open_tr".into(),
                icon: "languages".into(),
                icon_image: None,
                title: "本地离线翻译".into(),
                meta: Some(self.status_summary()),
                inline_answer: None,
                score: 960,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "open_surface".into(),
                    label: "打开面板".into(),
                    icon: "languages".into(),
                    shortcut: Some("↵".into()),
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            }];
        }

        if let Some(rest) = strip_translate_prefix(trimmed) {
            let target = detect_target_lang(rest);
            return vec![QueryHit {
                module_id: OCR_TRANSLATE_MODULE_ID.into(),
                id: format!("ocr_translate.quick_tr:{rest}"),
                icon: "languages".into(),
                icon_image: None,
                title: format!("翻译为{}：{rest}", target.label()),
                meta: Some(self.handle.translate_tier().display_name().into()),
                inline_answer: None,
                score: 955,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "translate_open".into(),
                    label: "离线翻译".into(),
                    icon: "languages".into(),
                    shortcut: Some("↵".into()),
                    requires_confirmation: false,
                },
                secondary_actions: vec![Action {
                    id: "open_surface".into(),
                    label: "打开双栏面板".into(),
                    icon: "scan-text".into(),
                    shortcut: None,
                    requires_confirmation: false,
                }],
            }];
        }

        Vec::new()
    }

    fn open_surface(
        &self,
        entry_id: &str,
        payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        if entry_id != OCR_TRANSLATE_SURFACE_ID {
            return Err(ModuleError::Execution(format!("不支持的视图入口：{entry_id}")));
        }
        let left = match payload {
            Some(Payload::Text(t)) => t,
            _ => String::new(),
        };
        Ok(self.build_surface(left, String::new(), None))
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "open_surface" => {
                let left = match payload {
                    Payload::Text(t) => t,
                    _ => String::new(),
                };
                Ok(ActionOutcome::OpenSurface(self.build_surface(
                    left,
                    String::new(),
                    None,
                )))
            }
            "translate_open" => {
                let text = match payload {
                    Payload::Text(t) => t,
                    _ => String::new(),
                };
                match self.handle.translate_text(&text, TargetLang::Auto) {
                    Ok(translated) => Ok(ActionOutcome::OpenSurface(self.build_surface(
                        text,
                        translated,
                        None,
                    ))),
                    Err(err) => Ok(ActionOutcome::OpenSurface(self.build_surface(
                        text,
                        String::new(),
                        Some(err),
                    ))),
                }
            }
            "translate" => {
                let text = match payload {
                    Payload::Text(t) => t,
                    _ => return Err(ModuleError::InvalidPayload("缺少待翻译文本".into())),
                };
                let translated = self
                    .handle
                    .translate_text(&text, TargetLang::Auto)
                    .map_err(ModuleError::Execution)?;
                Ok(ActionOutcome::CopyToClipboard(translated))
            }
            "shutdown_worker" => {
                self.handle.shutdown_worker();
                Ok(ActionOutcome::StatusHint("已卸载本地翻译模型".into()))
            }
            other => Err(ModuleError::Execution(format!("未知动作：{other}"))),
        }
    }
}

pub fn strip_translate_prefix(trimmed: &str) -> Option<&str> {
    for kw in ["fy", "fanyi"] {
        if let Some((prefix, rest)) = trimmed.split_at_checked(kw.len())
            && prefix.eq_ignore_ascii_case(kw)
            && let Some(first) = rest.chars().next()
            && first.is_whitespace()
        {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    if let Some(rest) = trimmed.strip_prefix("翻译") {
        let rest = rest.trim();
        if !rest.is_empty() {
            return Some(rest);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
    use nookim_sdk::{PermissionReport, TargetPrivilege, UiSurfaceSpec};

    use super::*;

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: OCR_TRANSLATE_MODULE_ID.into(),
            data_dir: PathBuf::from("/tmp/nookim-ocr-test"),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Unknown,
            },
        }
    }

    fn make_hub() -> ModelHubHandle {
        ModelHubHandle::new(
            PathBuf::from("/tmp/nookim-nonexistent-models"),
            PathBuf::from("/tmp/nookim-nonexistent-runtime"),
        )
    }

    #[test]
    fn merge_ocr_lines_sorts_scrambled_rows_and_spaces_ascii_only() {
        let boxes = vec![
            OcrLine {
                text: "世界".into(),
                confidence: 0.9,
                bbox: OcrBox {
                    x: 0.22,
                    y: 0.40,
                    w: 0.10,
                    h: 0.05,
                },
            },
            OcrLine {
                text: "world".into(),
                confidence: 0.95,
                bbox: OcrBox {
                    x: 0.24,
                    y: 0.105,
                    w: 0.12,
                    h: 0.05,
                },
            },
            OcrLine {
                text: "你好".into(),
                confidence: 0.8,
                bbox: OcrBox {
                    x: 0.10,
                    y: 0.405,
                    w: 0.10,
                    h: 0.05,
                },
            },
            OcrLine {
                text: "hello".into(),
                confidence: 0.85,
                bbox: OcrBox {
                    x: 0.10,
                    y: 0.10,
                    w: 0.11,
                    h: 0.05,
                },
            },
            OcrLine {
                text: "!".into(),
                confidence: 1.0,
                bbox: OcrBox {
                    x: 0.37,
                    y: 0.10,
                    w: 0.02,
                    h: 0.05,
                },
            },
        ];

        let merged = merge_ocr_lines(boxes);
        assert_eq!(merged.len(), 2);

        assert_eq!(merged[0].text, "hello world!");
        assert!((merged[0].confidence - (0.85 + 0.95 + 1.0) / 3.0).abs() < 1e-5);
        assert!((merged[0].bbox.x - 0.10).abs() < 1e-5);
        assert!((merged[0].bbox.y - 0.10).abs() < 1e-5);
        assert!((merged[0].bbox.w - 0.29).abs() < 1e-5);
        assert!((merged[0].bbox.h - 0.055).abs() < 1e-5);

        assert_eq!(merged[1].text, "你好世界");
        assert!((merged[1].confidence - 0.85).abs() < 1e-5);
        assert!((merged[1].bbox.x - 0.10).abs() < 1e-5);
        assert!((merged[1].bbox.w - 0.22).abs() < 1e-5);
    }

    #[test]
    fn ctc_greedy_decode_collapses_blanks_duplicates_and_space_token() {
        let dict = vec!["a".into(), "b".into(), "space".into(), " ".into()];
        let num_classes = 5;
        let probs: Vec<f32> = [
            0, 1, 1, 0, 1, 3, 4, 2, 2, 0,
        ]
        .into_iter()
        .flat_map(|idx| {
            let mut row = [0.02f32; 5];
            row[idx] = 0.92;
            row
        })
        .collect();

        let (text, conf) = ctc_greedy_decode(&probs, 10, num_classes, &dict);
        assert_eq!(text, "aa  b");
        assert!((conf - 0.92).abs() < 1e-5);
    }

    #[test]
    fn ctc_greedy_decode_supports_paddle_implicit_space_class() {
        let dict = vec!["H".into(), "i".into()];
        let num_classes = 4;
        let probs: Vec<f32> = [1, 3, 2, 1]
            .into_iter()
            .flat_map(|idx| {
                let mut row = [0.02f32; 4];
                row[idx] = 0.92;
                row
            })
            .collect();
        let (text, conf) = ctc_greedy_decode(&probs, 4, num_classes, &dict);
        assert_eq!(text, "H iH");
        assert!((conf - 0.92).abs() < 1e-5);
    }

    #[test]
    fn parse_charset_metadata_preserves_literal_space() {
        let raw = "0\n1\n \n你\r\n好\n";
        let dict = parse_charset_metadata(raw);
        assert_eq!(dict, vec!["0", "1", " ", "你", "好"]);
    }

    #[test]
    fn detect_target_lang_handles_chinese_english_and_mixed_code() {
        assert_eq!(detect_target_lang("你好，世界"), TargetLang::En);
        assert_eq!(detect_target_lang("Hello, world!"), TargetLang::ZhCn);
        assert_eq!(
            detect_target_lang("let msg = \"error\"; // 修复登录"),
            TargetLang::ZhCn
        );
        assert_eq!(
            detect_target_lang("修复按钮在 macOS 上的渲染"),
            TargetLang::En
        );
    }

    #[test]
    fn build_llama_server_args_contains_expected_flags() {
        let args = build_llama_server_args(Path::new("/models/hymt.gguf"), 18080, 99);
        assert_eq!(
            args,
            vec![
                "-m",
                "/models/hymt.gguf",
                "--host",
                "127.0.0.1",
                "--port",
                "18080",
                "-c",
                "4096",
                "-ngl",
                "99",
                "--log-disable",
            ]
        );
    }

    #[test]
    fn build_translate_messages_preserves_placeholders_instruction() {
        let msgs = build_translate_messages("Found {{count}} items (%d)", TargetLang::Auto);
        assert_eq!(msgs.len(), 2);
        let sys = msgs[0]["content"].as_str().unwrap_or_default();
        assert!(sys.contains("{{placeholders}}"));
        assert!(sys.contains("%d"));
        assert!(sys.contains("JSON"));
        assert!(sys.contains("URL"));
        let user = msgs[1]["content"].as_str().unwrap_or_default();
        assert!(user.contains("简体中文"));
        assert!(user.contains("Found {{count}} items (%d)"));
    }

    #[test]
    fn extract_det_boxes_finds_synthetic_components_and_skips_noise() {
        let w = 64;
        let h = 64;
        let mut map = vec![0.0f32; w * h];

        for y in 10..20 {
            for x in 8..40 {
                map[y * w + x] = 0.85;
            }
        }
        for y in 40..50 {
            for x in 12..36 {
                map[y * w + x] = 0.7;
            }
        }
        for y in 2..4 {
            for x in 2..4 {
                map[y * w + x] = 0.9;
            }
        }

        let boxes = extract_det_boxes(&map, w, h, 0.3, 4, 200);
        assert_eq!(boxes.len(), 2);
        assert!(boxes[0].y0 < boxes[1].y0);
        assert!(boxes[0].x0 <= 8 && boxes[0].x1 >= 40);
        assert!(boxes[1].x0 <= 12 && boxes[1].x1 >= 36);
    }

    #[test]
    fn missing_models_return_chinese_hint_gracefully() {
        let img = RgbaImage::from_pixel(16, 16, Rgba([255, 255, 255, 255]));
        let mut buf = std::io::Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(img)
            .write_to(&mut buf, ImageFormat::Png)
            .unwrap();

        let handle = OcrTranslateHandle::new(make_hub(), 180);
        let ocr_err = handle.recognize_image_bytes(buf.get_ref()).unwrap_err();
        assert!(ocr_err.contains("PP-OCRv5"));
        assert!(ocr_err.contains("下载"));

        let tr_err = handle.translate_text("hello", TargetLang::ZhCn).unwrap_err();
        assert!(tr_err.contains("Hy-MT3") || tr_err.contains("翻译模型"));
        assert_eq!(handle.worker_status(), TranslateWorkerStatus::MissingModel);
    }

    #[test]
    fn module_manifest_and_query_contract() {
        let handle = OcrTranslateHandle::new(make_hub(), 180);
        let module = OcrTranslateModule::new(handle);
        let m = module.manifest();
        assert_eq!(m.id, "builtin.ocr_translate");
        assert_eq!(m.name, "本地识字与翻译");
        assert!(m.default_enabled);
        assert!(!m.core_locked);
        assert_eq!(m.supported_os, SupportedOs::All);
        assert_eq!(m.triggers, &["ocr", "识字", "fy", "fanyi", "翻译"]);

        let ctx = test_ctx();
        let ocr_hits = module.query(&QueryContext {
            raw_input: "ocr".into(),
            clipboard: None,
        });
        assert_eq!(ocr_hits.len(), 1);
        assert_eq!(ocr_hits[0].primary_action.id, "open_surface");

        let zh_ocr_hits = module.query(&QueryContext {
            raw_input: "识字".into(),
            clipboard: None,
        });
        assert_eq!(zh_ocr_hits.len(), 1);

        for q in ["fy", "fanyi", "翻译"] {
            let hits = module.query(&QueryContext {
                raw_input: q.into(),
                clipboard: None,
            });
            assert_eq!(hits.len(), 1, "expected entry hit for {q}");
            assert_eq!(hits[0].primary_action.id, "open_surface");
        }

        for q in ["fy lexicon", "FY hello world", "fanyi hello world", "翻译 你好世界"] {
            let hits = module.query(&QueryContext {
                raw_input: q.into(),
                clipboard: None,
            });
            assert_eq!(hits.len(), 1, "expected quick translate hit for {q}");
            assert_eq!(hits[0].primary_action.id, "translate_open");
        }

        for q in ["tr", "tr hello world", "fanyile"] {
            let hits = module.query(&QueryContext {
                raw_input: q.into(),
                clipboard: None,
            });
            assert!(hits.is_empty(), "expected no translate hit for {q}");
        }

        let surface = module
            .open_surface(OCR_TRANSLATE_SURFACE_ID, None, &ctx)
            .unwrap();
        assert_eq!(surface.surface_id, "ocr_translate.main");
        assert!(matches!(surface.spec, UiSurfaceSpec::DualPane(_)));
    }
}
