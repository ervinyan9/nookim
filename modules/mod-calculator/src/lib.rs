pub mod eval;
pub mod fx;

use std::sync::Mutex;

use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleManifest, ModuleResult,
    NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs,
};

pub use crate::eval::{EvalResult, evaluate, format_number};
pub use crate::fx::{Currency, FxRates, evaluate_fx, evaluate_fx_with_rates};

pub const CALCULATOR_MODULE_ID: &str = "builtin.calculator";

const MANIFEST: ModuleManifest = ModuleManifest {
    id: CALCULATOR_MODULE_ID,
    name: "实时计算与换算",
    icon: "sparkles",
    triggers: &[],
    capabilities: &[],
    required_permissions: &[],
    supported_os: SupportedOs::All,
    default_enabled: true,
    core_locked: false,
    mcp_policy: McpExposurePolicy::Disabled,
};

#[derive(Default)]
pub struct CalculatorModule {
    last_eval: Mutex<Option<EvalResult>>,
}

impl CalculatorModule {
    pub fn new() -> Self {
        Self::default()
    }

    fn resolve_value(&self, payload: Payload) -> Option<String> {
        match payload {
            Payload::Text(text) => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    return self
                        .last_eval
                        .lock()
                        .ok()
                        .and_then(|guard| guard.as_ref().map(|r| r.raw_value.clone()));
                }
                if let Ok(guard) = self.last_eval.lock()
                    && let Some(last) = guard.as_ref()
                    && last.display == trimmed
                {
                    return Some(last.raw_value.clone());
                }
                Some(trimmed.to_string())
            }
            Payload::Empty => self
                .last_eval
                .lock()
                .ok()
                .and_then(|guard| guard.as_ref().map(|r| r.raw_value.clone())),
            _ => None,
        }
    }
}

impl NookimModule for CalculatorModule {
    fn manifest(&self) -> &ModuleManifest {
        &MANIFEST
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let Some(result) = evaluate(&input.raw_input) else {
            return Vec::new();
        };

        if let Ok(mut guard) = self.last_eval.lock() {
            *guard = Some(result.clone());
        }

        vec![QueryHit {
            module_id: CALCULATOR_MODULE_ID.into(),
            id: "calculator.result".into(),
            icon: "sparkles".into(),
            icon_image: None,
            title: result.display.clone(),
            meta: Some(result.summary),
            inline_answer: Some(format!("= {}", result.display)),
            score: 990,
            signal: RowSignal::Ok,
            primary_action: Action {
                id: "copy".into(),
                label: "复制结果".into(),
                icon: "copy".into(),
                shortcut: Some("↵".into()),
                requires_confirmation: false,
            },
            secondary_actions: vec![Action {
                id: "paste".into(),
                label: "回贴结果".into(),
                icon: "clipboard".into(),
                shortcut: Some("Ctrl+↵".into()),
                requires_confirmation: false,
            }],
        }]
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "copy" => match self.resolve_value(payload) {
                Some(val) => Ok(ActionOutcome::CopyToClipboard(val)),
                None => Ok(ActionOutcome::Done),
            },
            "paste" => match self.resolve_value(payload) {
                Some(val) => Ok(ActionOutcome::AutoPaste(val)),
                None => Ok(ActionOutcome::Done),
            },
            _ => Ok(ActionOutcome::Done),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use nookim_sdk::{PermissionReport, TargetPrivilege};

    use super::*;

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: CALCULATOR_MODULE_ID.into(),
            data_dir: PathBuf::from("."),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        }
    }

    #[test]
    fn manifest_matches_contract() {
        let module = CalculatorModule::new();
        let m = module.manifest();
        assert_eq!(m.id, "builtin.calculator");
        assert_eq!(m.name, "实时计算与换算");
        assert_eq!(m.icon, "sparkles");
        assert!(m.default_enabled);
        assert!(!m.core_locked);
        assert_eq!(m.supported_os, SupportedOs::All);
        assert_eq!(m.mcp_policy, McpExposurePolicy::Disabled);
    }

    #[test]
    fn query_and_execute_copy_and_paste_actions() {
        let module = CalculatorModule::default();
        let ctx = test_ctx();

        let hits = module.query(&QueryContext {
            raw_input: "24px to rem".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        let hit = &hits[0];
        assert_eq!(hit.module_id, CALCULATOR_MODULE_ID);
        assert_eq!(hit.score, 990);
        assert_eq!(hit.title, "1.5 rem");
        assert_eq!(hit.inline_answer.as_deref(), Some("= 1.5 rem"));
        assert!(hit.meta.is_some());
        assert_eq!(hit.primary_action.id, "copy");
        assert_eq!(hit.secondary_actions.len(), 1);
        assert_eq!(hit.secondary_actions[0].id, "paste");

        // Shell passes `Payload::Text(hit.title)`; module resolves clean `raw_value` (`"1.5"`)
        let copy_outcome = module
            .execute("copy", Payload::Text(hit.title.clone()), &ctx)
            .unwrap();
        assert!(matches!(
            copy_outcome,
            ActionOutcome::CopyToClipboard(ref s) if s == "1.5"
        ));

        let paste_outcome = module
            .execute("paste", Payload::Text(hit.title.clone()), &ctx)
            .unwrap();
        assert!(matches!(
            paste_outcome,
            ActionOutcome::AutoPaste(ref s) if s == "1.5"
        ));
    }

    #[test]
    fn query_returns_empty_for_non_expressions() {
        let module = CalculatorModule::default();
        for q in ["", "42", "2026", "chrome", "jt", "pi", "e", "v2", r"D:\project"] {
            let hits = module.query(&QueryContext {
                raw_input: q.into(),
                clipboard: None,
            });
            assert!(hits.is_empty(), "expected no hit for `{q}`");
        }
    }

    #[test]
    fn query_returns_hit_for_arithmetic_and_hex() {
        let module = CalculatorModule::default();
        let ctx = test_ctx();

        let hits = module.query(&QueryContext {
            raw_input: "200 * 15%".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "30");
        assert_eq!(hits[0].inline_answer.as_deref(), Some("= 30"));

        let hits = module.query(&QueryContext {
            raw_input: "255 to hex".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "0xFF");
        assert_eq!(hits[0].inline_answer.as_deref(), Some("= 0xFF"));

        let outcome = module.execute("copy", Payload::Empty, &ctx).unwrap();
        assert!(matches!(
            outcome,
            ActionOutcome::CopyToClipboard(ref s) if s == "0xFF"
        ));
    }

    #[test]
    fn query_handles_weight_time_and_fx_conversions() {
        let module = CalculatorModule::default();
        let ctx = test_ctx();

        let weight = module.query(&QueryContext {
            raw_input: "1kg to 斤".into(),
            clipboard: None,
        });
        assert_eq!(weight.len(), 1);
        assert_eq!(weight[0].title, "2 斤");

        let time = module.query(&QueryContext {
            raw_input: "1天转小时".into(),
            clipboard: None,
        });
        assert_eq!(time.len(), 1);
        assert_eq!(time[0].title, "24 h");

        let fx = module.query(&QueryContext {
            raw_input: "100 usd to cny".into(),
            clipboard: None,
        });
        assert_eq!(fx.len(), 1);
        assert_eq!(fx[0].title, "720.00 CNY");
        assert!(fx[0].meta.as_deref().unwrap().contains("汇率 · 离线参考"));

        let outcome = module
            .execute("copy", Payload::Text(fx[0].title.clone()), &ctx)
            .unwrap();
        assert!(matches!(
            outcome,
            ActionOutcome::CopyToClipboard(ref s) if s == "720.00"
        ));
    }
}
