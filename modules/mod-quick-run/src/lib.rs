use nookim_sdk::{
    Action, ActionOutcome, Capability, McpExposurePolicy, ModuleContext, ModuleManifest,
    ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs,
};

/// 示范可插拔模块（可随时开启/关闭，仅依赖 nookim-sdk）：
/// 1) 识别 URL 直接浏览器跳转；
/// 2) 识别 `> ` 前缀或常见命令行前缀，提供一键执行入口；
/// 3) 演示普通快捷跳转项。
pub struct QuickRunModule {
    manifest: ModuleManifest,
}

impl Default for QuickRunModule {
    fn default() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "builtin.quick_run",
                name: "直达与快跑",
                icon: "run",
                triggers: &["go", "run", ">", "http"],
                capabilities: &[Capability::OpenUrl, Capability::RunCommand],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
        }
    }
}

impl NookimModule for QuickRunModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim();
        let mut hits = Vec::new();

        if q.starts_with("http://") || q.starts_with("https://") {
            hits.push(QueryHit {
                module_id: self.manifest.id.into(),
                id: "quick.open_url".into(),
                icon: "web".into(),
                icon_image: None,
                title: q.to_string(),
                meta: Some("浏览器".into()),
                inline_answer: None,
                score: 300,
                signal: RowSignal::Ok,
                primary_action: Action {
                    id: "open_url".into(),
                    label: "打开".into(),
                    icon: "web".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
            return hits;
        }

        if let Some(cmd) = q.strip_prefix('>') {
            let trimmed = cmd.trim();
            if !trimmed.is_empty() {
                hits.push(QueryHit {
                    module_id: self.manifest.id.into(),
                    id: "quick.shell_cmd".into(),
                    icon: "sh".into(),
                    icon_image: None,
                    title: trimmed.to_string(),
                    meta: Some("终端".into()),
                    inline_answer: None,
                    score: 320,
                    signal: RowSignal::Warn,
                    primary_action: Action {
                        id: "run_cmd".into(),
                        label: "运行".into(),
                        icon: "sh".into(),
                        shortcut: None,
                        requires_confirmation: true,
                    },
                    secondary_actions: Vec::new(),
                });
                return hits;
            }
        }

        hits
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "open_github" => Ok(ActionOutcome::OpenExternalUrl("https://github.com".into())),
            "open_url" => match payload {
                Payload::Text(url) => Ok(ActionOutcome::OpenExternalUrl(url)),
                _ => Ok(ActionOutcome::Done),
            },
            "run_cmd" => match payload {
                Payload::Text(cmd) => Ok(ActionOutcome::StatusHint(format!("待确认运行: {cmd}"))),
                _ => Ok(ActionOutcome::Done),
            },
            _ => Ok(ActionOutcome::Done),
        }
    }
}
