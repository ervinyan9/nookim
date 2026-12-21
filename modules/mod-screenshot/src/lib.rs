use nookim_sdk::{
    Action, ActionOutcome, Capability, McpExposurePolicy, ModuleContext, ModuleManifest,
    ModuleResult, NookimModule, Payload, PermissionKind, QueryContext, QueryHit, RowSignal,
    SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};

pub const SCREENSHOT_MODULE_ID: &str = "builtin.screenshot";
pub const SCREENSHOT_SURFACE_ID: &str = "capture.overlay";

const MANIFEST: ModuleManifest = ModuleManifest {
    id: SCREENSHOT_MODULE_ID,
    name: "截屏与桌面钉图",
    icon: "crop",
    triggers: &["jp", "jietu", "截屏", "截图", "snip", "crop"],
    capabilities: &[Capability::CaptureScreen],
    required_permissions: &[PermissionKind::ScreenRecording],
    supported_os: SupportedOs::All,
    default_enabled: true,
    core_locked: false,
    mcp_policy: McpExposurePolicy::Disabled,
};

#[derive(Default)]
pub struct ScreenshotModule;

impl NookimModule for ScreenshotModule {
    fn manifest(&self) -> &ModuleManifest {
        &MANIFEST
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let Some(score) = match_screenshot_trigger(&q) else {
            return Vec::new();
        };

        vec![QueryHit {
            module_id: SCREENSHOT_MODULE_ID.into(),
            id: "screenshot.capture.entry".into(),
            icon: "crop".into(),
            icon_image: None,
            title: "框选截屏 / 桌面钉图".into(),
            meta: Some("冻结框选 · 标注 · 复制 / 保存 / 钉到桌面".into()),
            inline_answer: None,
            score,
            signal: RowSignal::None,
            primary_action: Action {
                id: "screenshot.capture".into(),
                label: "开始截屏".into(),
                icon: "crop".into(),
                shortcut: Some("↵".into()),
                requires_confirmation: false,
            },
            secondary_actions: Vec::new(),
        }]
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "screenshot.capture" | "capability.default" => Ok(ActionOutcome::OpenSurface(
                UiSurfaceHandle::new(
                    SCREENSHOT_MODULE_ID,
                    SCREENSHOT_SURFACE_ID,
                    UiSurfaceSpec::CustomOverlay {
                        overlay_kind: "screenshot.capture".into(),
                    },
                ),
            )),
            _ => Ok(ActionOutcome::Done),
        }
    }
}

fn match_screenshot_trigger(q: &str) -> Option<u32> {
    if q.is_empty() {
        return None;
    }
    if matches!(
        q,
        "jp" | "jieping"
            | "jietu"
            | "截屏"
            | "截图"
            | "snip"
            | "screenshot"
            | "crop"
            | "钉图"
            | "pin"
    ) {
        return Some(975);
    }
    if q.len() >= 2
        && ("jieping".starts_with(q)
            || "jietu".starts_with(q)
            || "screenshot".starts_with(q)
            || "snipaste".starts_with(q)
            || "crop".starts_with(q)
            || "dingtu".starts_with(q))
    {
        return Some(930);
    }
    if q == "jt" {
        // `jt` 优先命中剪贴板（970），截屏紧随其后（910）
        return Some(910);
    }
    if q.contains("截屏") || q.contains("截图") || q.contains("钉图") {
        return Some(950);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screenshot_triggers_match_pinyin_english_and_chinese() {
        let module = ScreenshotModule;
        for q in [
            "jp",
            "jietu",
            "jieping",
            "截屏",
            "截图",
            "snip",
            "screenshot",
            "钉图",
        ] {
            let hits = module.query(&QueryContext {
                raw_input: q.into(),
                clipboard: None,
            });
            assert_eq!(hits.len(), 1, "expected screenshot hit for `{q}`");
            assert_eq!(hits[0].primary_action.id, "screenshot.capture");
        }
        assert!(
            module
                .query(&QueryContext {
                    raw_input: String::new(),
                    clipboard: None,
                })
                .is_empty()
        );
    }
}
