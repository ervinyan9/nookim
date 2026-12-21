use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::Arc;

use nookim_platform::PlatformHal;
use nookim_sdk::{
    ActionOutcome, Capability, ClipboardSample, McpExposurePolicy, ModuleContext, ModuleError,
    ModuleId, ModuleManifest, NookimModule, Payload, PermissionReport, QueryContext, QueryHit,
    ToolSpec,
};

use crate::router::fuzzy_match_score;
use crate::storage::ScopedStorage;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModuleState {
    Disabled,
    Active,
    UnsupportedOs,
    Faulted(String),
}

#[derive(Debug, Clone)]
pub struct ModuleSnapshot {
    pub manifest: ModuleManifest,
    pub state: ModuleState,
}

struct ModuleEntry {
    instance: Box<dyn NookimModule>,
    state: ModuleState,
}

/// 微内核模块总管：负责动态启停、故障舱壁隔离、能力意图转发与 MCP 最小暴露过滤。
pub struct ModuleSupervisor {
    entries: HashMap<ModuleId, ModuleEntry>,
    order: Vec<ModuleId>,
    storage: Arc<ScopedStorage>,
    platform: Arc<dyn PlatformHal>,
    data_root: PathBuf,
}

impl ModuleSupervisor {
    pub fn new(
        storage: Arc<ScopedStorage>,
        platform: Arc<dyn PlatformHal>,
        data_root: PathBuf,
    ) -> Self {
        Self {
            entries: HashMap::new(),
            order: Vec::new(),
            storage,
            platform,
            data_root,
        }
    }

    pub fn register(&mut self, module: Box<dyn NookimModule>) {
        let manifest = module.manifest().clone();
        let id = manifest.id;

        if !manifest.supported_os.matches_os(self.platform.os_name()) {
            self.entries.insert(
                id,
                ModuleEntry {
                    instance: module,
                    state: ModuleState::UnsupportedOs,
                },
            );
            self.order.push(id);
            return;
        }

        let persisted = self.storage.get_module_enabled(id).ok().flatten();
        let should_enable = if manifest.core_locked {
            true
        } else {
            persisted.unwrap_or(manifest.default_enabled)
        };

        self.entries.insert(
            id,
            ModuleEntry {
                instance: module,
                state: ModuleState::Disabled,
            },
        );
        self.order.push(id);

        if should_enable {
            let _ = self.enable_module(id);
        }
    }

    pub fn snapshots(&self) -> Vec<ModuleSnapshot> {
        self.order
            .iter()
            .filter_map(|id| self.entries.get(id))
            .map(|e| ModuleSnapshot {
                manifest: e.instance.manifest().clone(),
                state: e.state.clone(),
            })
            .collect()
    }

    pub fn state_of(&self, id: ModuleId) -> Option<ModuleState> {
        self.entries.get(id).map(|e| e.state.clone())
    }

    pub fn inspect_permissions(&self) -> PermissionReport {
        self.platform.inspect_permissions()
    }

    pub fn enable_module(&mut self, id: ModuleId) -> Result<(), String> {
        let ctx = self.make_context(id);
        let os_name = self.platform.os_name();
        let entry = self
            .entries
            .get_mut(id)
            .ok_or_else(|| format!("module not found: {id}"))?;

        if !entry.instance.manifest().supported_os.matches_os(os_name) {
            entry.state = ModuleState::UnsupportedOs;
            return Err(format!("module {id} is not supported on {os_name}"));
        }

        let outcome = catch_unwind(AssertUnwindSafe(|| entry.instance.on_enable(&ctx)));
        match outcome {
            Ok(Ok(())) => {
                entry.state = ModuleState::Active;
                let _ = self.storage.set_module_enabled(id, true);
                Ok(())
            }
            Ok(Err(err)) => {
                entry.state = ModuleState::Faulted(err.to_string());
                Err(err.to_string())
            }
            Err(panic_payload) => {
                let msg = format_panic(panic_payload);
                entry.state = ModuleState::Faulted(msg.clone());
                Err(msg)
            }
        }
    }

    pub fn disable_module(&mut self, id: ModuleId) -> Result<(), String> {
        let entry = self
            .entries
            .get_mut(id)
            .ok_or_else(|| format!("module not found: {id}"))?;

        if entry.instance.manifest().core_locked {
            return Err("core module cannot be disabled".into());
        }

        let _ = catch_unwind(AssertUnwindSafe(|| entry.instance.on_disable()));
        entry.state = ModuleState::Disabled;
        let _ = self.storage.set_module_enabled(id, false);
        Ok(())
    }

    pub fn toggle_module(&mut self, id: ModuleId) -> Result<ModuleState, String> {
        match self.state_of(id) {
            Some(ModuleState::Active) => {
                self.disable_module(id)?;
                Ok(ModuleState::Disabled)
            }
            Some(ModuleState::Disabled) | Some(ModuleState::Faulted(_)) => {
                self.enable_module(id)?;
                Ok(ModuleState::Active)
            }
            Some(ModuleState::UnsupportedOs) => {
                Err(format!("module {id} is not supported on this OS"))
            }
            None => Err(format!("module not found: {id}")),
        }
    }

    /// 跨所有已启用模块执行搜索：任何单个模块 panic 会被立即原地熔断，绝不影响其余模块。
    pub fn query(&mut self, raw_input: &str, clipboard: Option<ClipboardSample>) -> Vec<QueryHit> {
        let qctx = QueryContext {
            raw_input: raw_input.to_string(),
            clipboard,
        };
        let mut hits = Vec::new();
        let mut newly_faulted: Vec<(ModuleId, String)> = Vec::new();

        for &id in &self.order {
            let Some(entry) = self.entries.get(id) else {
                continue;
            };
            if entry.state != ModuleState::Active {
                continue;
            }

            let res = catch_unwind(AssertUnwindSafe(|| entry.instance.query(&qctx)));
            match res {
                Ok(mut module_hits) => {
                    for hit in &mut module_hits {
                        if let Some(fuzzy) = fuzzy_match_score(raw_input, &hit.title) {
                            hit.score = hit.score.saturating_add(fuzzy);
                        }
                    }
                    hits.extend(module_hits);
                }
                Err(panic_payload) => {
                    newly_faulted.push((id, format_panic(panic_payload)));
                }
            }
        }

        for (id, reason) in newly_faulted {
            if let Some(entry) = self.entries.get_mut(id) {
                entry.state = ModuleState::Faulted(reason);
            }
        }

        hits.sort_by_key(|h| std::cmp::Reverse(h.score));
        hits
    }

    /// 执行动作并统一处理底座效果（自动回贴 UIPI 降级、跨模块 Capability 路由等）。
    pub fn execute(
        &mut self,
        module_id: &str,
        action_id: &str,
        payload: Payload,
    ) -> Result<ActionOutcome, ModuleError> {
        let Some(&static_id) = self.order.iter().find(|&&id| id == module_id) else {
            return Err(ModuleError::Execution(format!(
                "module not registered: {module_id}"
            )));
        };

        let ctx = self.make_context(static_id);
        let outcome = {
            let entry = self.entries.get_mut(static_id).unwrap();
            if entry.state != ModuleState::Active {
                return Err(ModuleError::Fault(format!("module {static_id} is not active")));
            }
            match catch_unwind(AssertUnwindSafe(|| {
                entry.instance.execute(action_id, payload, &ctx)
            })) {
                Ok(res) => res?,
                Err(panic_payload) => {
                    let msg = format_panic(panic_payload);
                    entry.state = ModuleState::Faulted(msg.clone());
                    return Err(ModuleError::Fault(msg));
                }
            }
        };

        self.handle_outcome(outcome)
    }

    fn handle_outcome(&mut self, outcome: ActionOutcome) -> Result<ActionOutcome, ModuleError> {
        match outcome {
            ActionOutcome::CopyToClipboard(text) => Ok(ActionOutcome::CopyToClipboard(text)),
            ActionOutcome::AutoPaste(text) => Ok(ActionOutcome::AutoPaste(text)),
            ActionOutcome::OpenExternalUrl(url) => {
                self.platform
                    .open_external(&url)
                    .map_err(|e| ModuleError::Execution(e.to_string()))?;
                Ok(ActionOutcome::Done)
            }
            ActionOutcome::SpawnDetached { program, args } => {
                self.platform
                    .spawn_detached(&program, &args)
                    .map_err(|e| ModuleError::Execution(e.to_string()))?;
                Ok(ActionOutcome::Done)
            }
            ActionOutcome::InvokeCapability {
                capability,
                payload,
            } => self.dispatch_capability(capability, payload),
            other => Ok(other),
        }
    }

    /// 跨模块能力意图转发：若目标能力对应模块被用户关闭，则优雅提示而非报错崩溃。
    pub fn dispatch_capability(
        &mut self,
        capability: Capability,
        payload: Payload,
    ) -> Result<ActionOutcome, ModuleError> {
        let provider = self.order.iter().copied().find(|id| {
            self.entries.get(id).is_some_and(|e| {
                e.state == ModuleState::Active
                    && e.instance.manifest().capabilities.contains(&capability)
            })
        });

        let Some(target_id) = provider else {
            return Ok(ActionOutcome::StatusHint(format!(
                "未启用提供 {:?} 能力的模块",
                capability
            )));
        };

        self.execute(target_id, "capability.default", payload)
    }

    /// MCP 最小暴露门控：仅返回“已启用”且“策略非 Disabled”的工具。
    pub fn exposed_mcp_tools(&self) -> Vec<(ModuleId, ToolSpec)> {
        let mut out = Vec::new();
        for &id in &self.order {
            let Some(entry) = self.entries.get(id) else {
                continue;
            };
            if entry.state != ModuleState::Active {
                continue;
            }
            if entry.instance.manifest().mcp_policy == McpExposurePolicy::Disabled {
                continue;
            }
            for tool in entry.instance.tools() {
                if tool.policy != McpExposurePolicy::Disabled {
                    out.push((id, tool));
                }
            }
        }
        out
    }

    fn make_context(&self, id: ModuleId) -> ModuleContext {
        ModuleContext {
            module_id: id.to_string(),
            data_dir: self.data_root.join(id),
            permissions: self.platform.inspect_permissions(),
        }
    }
}

fn format_panic(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown module panic".into()
    }
}
