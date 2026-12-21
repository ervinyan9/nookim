use std::collections::{BTreeMap, HashSet};

use nookim_sdk::{HotkeyConflictKind, HotkeyModifier, HotkeyRegistrationState, HotkeySpec};

use crate::action_registry::ActionRegistry;

#[derive(Debug, Clone)]
pub struct HotkeyEntry {
    pub action_id: String,
    pub binding: Option<HotkeySpec>,
    pub state: HotkeyRegistrationState,
}

/// 统一快捷键注册与四层冲突检测器（对齐 docs/v1-baseline.md 契约 1）。
#[derive(Debug, Clone)]
pub struct HotkeyRegistry {
    entries: BTreeMap<String, HotkeyEntry>,
    disabled_modules: HashSet<String>,
    is_macos: bool,
    windows_mac_keymap_active: bool,
}

impl HotkeyRegistry {
    pub fn new(is_macos: bool, windows_mac_keymap_active: bool) -> Self {
        Self {
            entries: BTreeMap::new(),
            disabled_modules: HashSet::new(),
            is_macos,
            windows_mac_keymap_active,
        }
    }

    pub fn for_current_os(windows_mac_keymap_active: bool) -> Self {
        Self::new(cfg!(target_os = "macos"), windows_mac_keymap_active)
    }

    pub fn set_windows_mac_keymap_active(&mut self, active: bool) {
        self.windows_mac_keymap_active = active;
    }

    /// 从 ActionRegistry 载入默认快捷键，并叠加平台配置覆盖。
    pub fn sync_from_actions(
        &mut self,
        actions: &ActionRegistry,
        overrides: &BTreeMap<String, Option<String>>,
    ) {
        for spec in actions.list() {
            let raw = match overrides.get(&spec.id) {
                Some(Some(custom)) => Some(custom.as_str()),
                Some(None) => None,
                None => spec.default_hotkey.as_deref(),
            };
            let parsed = raw.and_then(HotkeySpec::parse);
            let is_module_disabled = spec
                .module_id
                .as_deref()
                .is_some_and(|m| self.disabled_modules.contains(m));

            let state = match (&parsed, is_module_disabled) {
                (None, _) => HotkeyRegistrationState::Unbound,
                (Some(_), true) => HotkeyRegistrationState::SuspendedByModuleDisabled,
                (Some(hk), false) => match self.check_conflict(actions, &spec.id, hk) {
                    Some(conflict) => HotkeyRegistrationState::Conflict(conflict),
                    None => HotkeyRegistrationState::Registered,
                },
            };

            self.entries.insert(
                spec.id.clone(),
                HotkeyEntry {
                    action_id: spec.id.clone(),
                    binding: parsed,
                    state,
                },
            );
        }
    }

    /// 四层冲突检测中的静态三层（① 内部冲突、② 系统保留键、④ Windows Mac 键位层语义冲突）。
    /// 第 ③ 层外部应用占用由平台注册回执 `mark_external_conflict` 上报。
    pub fn check_conflict(
        &self,
        actions: &ActionRegistry,
        target_action_id: &str,
        candidate: &HotkeySpec,
    ) -> Option<HotkeyConflictKind> {
        // ① 内部冲突：检查其他非禁用模块动作
        for (action_id, entry) in &self.entries {
            if action_id == target_action_id {
                continue;
            }
            if entry.state == HotkeyRegistrationState::SuspendedByModuleDisabled {
                continue;
            }
            if entry.binding.as_ref() == Some(candidate) {
                let title = actions
                    .get(action_id)
                    .map(|a| a.title.clone())
                    .unwrap_or_else(|| action_id.clone());
                return Some(HotkeyConflictKind::InternalAction {
                    action_id: action_id.clone(),
                    action_title: title,
                });
            }
        }

        // ② 系统保留组合键
        if let Some(reason) = system_reserved_reason(candidate, self.is_macos) {
            return Some(HotkeyConflictKind::SystemReserved(reason.into()));
        }

        // ④ Windows Mac Command 键位层语义冲突（仅在 Windows 且 Mac 键位启用时生效）
        if !self.is_macos
            && self.windows_mac_keymap_active
            && let Some(reason) = windows_mac_keymap_collision(candidate)
        {
            return Some(HotkeyConflictKind::MacKeymapCollision(reason.into()));
        }

        None
    }

    /// 尝试为指定动作绑定快捷键；若存在冲突则拒绝覆盖并返回明确冲突原因。
    pub fn bind(
        &mut self,
        actions: &ActionRegistry,
        action_id: &str,
        candidate: HotkeySpec,
    ) -> Result<(), HotkeyConflictKind> {
        if let Some(conflict) = self.check_conflict(actions, action_id, &candidate) {
            return Err(conflict);
        }

        let suspended = actions
            .get(action_id)
            .and_then(|s| s.module_id.as_deref())
            .is_some_and(|m| self.disabled_modules.contains(m));

        self.entries.insert(
            action_id.to_string(),
            HotkeyEntry {
                action_id: action_id.to_string(),
                binding: Some(candidate),
                state: if suspended {
                    HotkeyRegistrationState::SuspendedByModuleDisabled
                } else {
                    HotkeyRegistrationState::Registered
                },
            },
        );
        Ok(())
    }

    /// 清除绑定。
    pub fn unbind(&mut self, action_id: &str) {
        self.entries.insert(
            action_id.to_string(),
            HotkeyEntry {
                action_id: action_id.to_string(),
                binding: None,
                state: HotkeyRegistrationState::Unbound,
            },
        );
    }

    /// 恢复默认绑定。
    pub fn reset_default(
        &mut self,
        actions: &ActionRegistry,
        action_id: &str,
    ) -> Result<(), HotkeyConflictKind> {
        let Some(default_str) = actions
            .get(action_id)
            .and_then(|a| a.default_hotkey.as_deref())
        else {
            self.unbind(action_id);
            return Ok(());
        };
        let Some(spec) = HotkeySpec::parse(default_str) else {
            self.unbind(action_id);
            return Ok(());
        };
        self.bind(actions, action_id, spec)
    }

    /// 标记第 ③ 层外部应用占用（例如 Windows 上 Flow Launcher 正在占用 Alt+Space）。
    pub fn mark_external_conflict(&mut self, action_id: &str, reason: impl Into<String>) {
        if let Some(entry) = self.entries.get_mut(action_id) {
            entry.state = HotkeyRegistrationState::Conflict(HotkeyConflictKind::ExternalOccupied(
                reason.into(),
            ));
        }
    }

    /// 标记系统级注册成功。
    pub fn mark_registered(&mut self, action_id: &str) {
        if let Some(entry) = self.entries.get_mut(action_id)
            && entry.binding.is_some()
        {
            entry.state = HotkeyRegistrationState::Registered;
        }
    }

    /// 模块关闭：保留用户的快捷键配置不丢失，仅挂起注册态。
    pub fn suspend_module(&mut self, actions: &ActionRegistry, module_id: &str) {
        self.disabled_modules.insert(module_id.to_string());
        for spec in actions.actions_for_module(module_id) {
            if let Some(entry) = self.entries.get_mut(&spec.id)
                && entry.binding.is_some()
            {
                entry.state = HotkeyRegistrationState::SuspendedByModuleDisabled;
            }
        }
    }

    /// 模块重新启用：恢复并重新做冲突校验。
    pub fn resume_module(&mut self, actions: &ActionRegistry, module_id: &str) {
        self.disabled_modules.remove(module_id);
        let action_ids: Vec<String> = actions
            .actions_for_module(module_id)
            .into_iter()
            .map(|a| a.id.clone())
            .collect();

        for action_id in action_ids {
            let binding = self.entries.get(&action_id).and_then(|e| e.binding.clone());
            if let Some(hk) = binding {
                let state = match self.check_conflict(actions, &action_id, &hk) {
                    Some(conflict) => HotkeyRegistrationState::Conflict(conflict),
                    None => HotkeyRegistrationState::Registered,
                };
                if let Some(entry) = self.entries.get_mut(&action_id) {
                    entry.state = state;
                }
            }
        }
    }

    pub fn get(&self, action_id: &str) -> Option<&HotkeyEntry> {
        self.entries.get(action_id)
    }

    pub fn list(&self) -> Vec<&HotkeyEntry> {
        self.entries.values().collect()
    }

    pub fn has_any_conflict(&self) -> bool {
        self.entries
            .values()
            .any(|e| matches!(e.state, HotkeyRegistrationState::Conflict(_)))
    }

    pub fn export_overrides(&self) -> BTreeMap<String, Option<String>> {
        self.entries
            .iter()
            .map(|(k, v)| (k.clone(), v.binding.as_ref().map(HotkeySpec::canonical)))
            .collect()
    }
}

fn system_reserved_reason(spec: &HotkeySpec, is_macos: bool) -> Option<&'static str> {
    let mods = &spec.modifiers;
    let key = spec.key.as_str();
    if is_macos {
        if mods == &[HotkeyModifier::Meta] && matches!(key, "Q" | "Tab" | "H") {
            return Some("macOS 系统切换/退出组合");
        }
        return None;
    }

    // Windows 保留键
    if mods == &[HotkeyModifier::Alt] && matches!(key, "F4" | "Tab") {
        return Some("Windows 窗口关闭/切换组合");
    }
    if mods == &[HotkeyModifier::Meta] && matches!(key, "L" | "D" | "Tab") {
        return Some("Windows 锁屏/桌面系统保留键");
    }
    if mods == &[HotkeyModifier::Ctrl, HotkeyModifier::Alt] && key == "Delete" {
        return Some("Windows 安全注意序列");
    }
    None
}

fn windows_mac_keymap_collision(spec: &HotkeySpec) -> Option<&'static str> {
    // 物理 LAlt 在 Windows Mac 键位层下作为 Command 层使用：
    // Alt+Space 显式放行用于唤出桌角；其余纯 Alt + 编辑/常用单键已被 Mac Command 层占用。
    if spec.modifiers == [HotkeyModifier::Alt] {
        match spec.key.as_str() {
            "C" => return Some("LAlt+C 已映射为复制 (Ctrl+C)"),
            "V" => return Some("LAlt+V 已映射为粘贴 (Ctrl+V)"),
            "X" => return Some("LAlt+X 已映射为剪切 (Ctrl+X)"),
            "Z" => return Some("LAlt+Z 已映射为撤销 (Ctrl+Z)"),
            "A" => return Some("LAlt+A 已映射为全选 (Ctrl+A)"),
            "S" => return Some("LAlt+S 已映射为保存 (Ctrl+S)"),
            "W" => return Some("LAlt+W 已映射为关闭标签 (Ctrl+W)"),
            "Q" => return Some("LAlt+Q 已映射为退出应用 (Alt+F4)"),
            "F" => return Some("LAlt+F 已映射为查找 (Ctrl+F)"),
            "T" => return Some("LAlt+T 已映射为新建标签 (Ctrl+T)"),
            "Backspace" => return Some("LAlt+Backspace 已映射为删除至行首"),
            _ => {}
        }
    }
    None
}
