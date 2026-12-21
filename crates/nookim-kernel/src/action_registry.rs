use std::collections::BTreeMap;

use nookim_sdk::ActionSpec;

pub const ACTION_LAUNCHER_TOGGLE: &str = "launcher.toggle";
pub const ACTION_SCREENSHOT_CAPTURE: &str = "screenshot.capture";
pub const ACTION_CLIPBOARD_OPEN: &str = "clipboard.open";
pub const ACTION_SETTINGS_OPEN: &str = "settings.open";
pub const ACTION_THEME_TOGGLE: &str = "window.toggle_theme";
pub const ACTION_APP_QUIT: &str = "app.quit";

/// 内核级稳定动作注册表：搜索、动作菜单、全局热键与托盘统一通过稳定 Action ID 分发。
#[derive(Debug, Default, Clone)]
pub struct ActionRegistry {
    actions: BTreeMap<String, ActionSpec>,
}

impl ActionRegistry {
    pub fn with_core_defaults() -> Self {
        Self::with_core_defaults_for_os(cfg!(target_os = "macos"))
    }

    pub fn with_core_defaults_for_os(is_macos: bool) -> Self {
        let mut reg = Self::default();
        reg.register(ActionSpec {
            id: ACTION_LAUNCHER_TOGGLE.into(),
            title: "唤出 / 隐藏桌角".into(),
            module_id: None,
            default_hotkey: Some(if is_macos {
                "Meta+Space".into()
            } else {
                "Alt+Space".into()
            }),
            allow_global_hotkey: true,
        });
        reg.register(ActionSpec {
            id: ACTION_SCREENSHOT_CAPTURE.into(),
            title: "框选截屏 / 桌面钉图".into(),
            module_id: Some("builtin.screenshot".into()),
            default_hotkey: Some("F1".into()),
            allow_global_hotkey: true,
        });
        reg.register(ActionSpec {
            id: ACTION_CLIPBOARD_OPEN.into(),
            title: "打开剪贴板历史".into(),
            module_id: Some("builtin.clipboard".into()),
            default_hotkey: Some(if is_macos {
                "Alt+V".into()
            } else {
                "Ctrl+Shift+V".into()
            }),
            allow_global_hotkey: true,
        });
        reg.register(ActionSpec {
            id: ACTION_SETTINGS_OPEN.into(),
            title: "打开设置中心".into(),
            module_id: None,
            default_hotkey: Some(if is_macos {
                "Meta+,".into()
            } else {
                "Ctrl+,".into()
            }),
            allow_global_hotkey: false,
        });
        reg.register(ActionSpec {
            id: ACTION_THEME_TOGGLE.into(),
            title: "切换烟熏钛灰 / 阳极亮银主题".into(),
            module_id: None,
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        reg.register(ActionSpec {
            id: ACTION_APP_QUIT.into(),
            title: "退出桌角".into(),
            module_id: None,
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        reg
    }

    pub fn register(&mut self, spec: ActionSpec) {
        self.actions.insert(spec.id.clone(), spec);
    }

    pub fn get(&self, id: &str) -> Option<&ActionSpec> {
        self.actions.get(id)
    }

    pub fn list(&self) -> Vec<&ActionSpec> {
        self.actions.values().collect()
    }

    pub fn global_bindable(&self) -> Vec<&ActionSpec> {
        self.actions
            .values()
            .filter(|a| a.allow_global_hotkey)
            .collect()
    }

    pub fn actions_for_module(&self, module_id: &str) -> Vec<&ActionSpec> {
        self.actions
            .values()
            .filter(|a| a.module_id.as_deref() == Some(module_id))
            .collect()
    }
}
