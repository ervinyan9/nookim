use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleManifest, ModuleResult,
    NookimModule, Payload, PermissionKind, PermissionState, QueryContext, QueryHit, RowSignal,
    SupportedOs,
};

/// 底座系统权限体检模块（不可关闭，仅依赖 nookim-sdk）。
pub struct SystemDoctorModule {
    manifest: ModuleManifest,
}

impl Default for SystemDoctorModule {
    fn default() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "core.permission_doctor",
                name: "权限体检",
                icon: "shield",
                triggers: &["perm", "qx", "权限"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: true,
                mcp_policy: McpExposurePolicy::Disabled,
            },
        }
    }
}

impl NookimModule for SystemDoctorModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        let show = q.contains("perm")
            || q.contains("qx")
            || q.contains("权限")
            || q.contains("ax")
            || q.contains("screen");
        if !show {
            return Vec::new();
        }

        vec![
            QueryHit {
                module_id: self.manifest.id.into(),
                id: "perm.accessibility".into(),
                icon: "ax".into(),
                icon_image: None,
                title: "辅助功能权限".into(),
                meta: Some("分屏 / 自动回贴".into()),
                inline_answer: None,
                score: 80,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "open.accessibility".into(),
                    label: "授权".into(),
                    icon: "shield".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            },
            QueryHit {
                module_id: self.manifest.id.into(),
                id: "perm.screen".into(),
                icon: "cap".into(),
                icon_image: None,
                title: "屏幕录制权限".into(),
                meta: Some("截屏 / 取色".into()),
                inline_answer: None,
                score: 75,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "open.screen".into(),
                    label: "授权".into(),
                    icon: "shield".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            },
        ]
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        let target = match action_id {
            "open.accessibility" => PermissionKind::Accessibility,
            "open.screen" => PermissionKind::ScreenRecording,
            _ => return Ok(ActionOutcome::Done),
        };

        let state = ctx.permissions.state_of(target);
        if state == PermissionState::Granted {
            return Ok(ActionOutcome::StatusHint("已授权".into()));
        }

        if let Some(item) = ctx.permissions.items.iter().find(|i| i.kind == target)
            && let Some(uri) = &item.settings_uri
        {
            return Ok(ActionOutcome::OpenExternalUrl(uri.clone()));
        }

        Ok(ActionOutcome::StatusHint("请检查系统设置".into()))
    }
}
