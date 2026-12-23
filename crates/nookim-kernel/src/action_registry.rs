use std::collections::BTreeMap;

use nookim_sdk::ActionSpec;

pub const ACTION_LAUNCHER_TOGGLE: &str = "launcher.toggle";
pub const ACTION_SCREENSHOT_CAPTURE: &str = "screenshot.capture";
pub const ACTION_CLIPBOARD_OPEN: &str = "clipboard.open";
pub const ACTION_SETTINGS_OPEN: &str = "settings.open";
pub const ACTION_THEME_TOGGLE: &str = "window.toggle_theme";
pub const ACTION_APP_QUIT: &str = "app.quit";
pub const ACTION_SCRATCHPAD_OPEN: &str = "scratchpad.open";
pub const ACTION_SNIPPETS_OPEN: &str = "snippets.open";
pub const ACTION_STASH_OPEN: &str = "stash.open";
pub const ACTION_LEXICON_OPEN: &str = "lexicon.open";

pub const ACTION_WINDOW_LEFT_HALF: &str = "window.left_half";
pub const ACTION_WINDOW_RIGHT_HALF: &str = "window.right_half";
pub const ACTION_WINDOW_TOP_HALF: &str = "window.top_half";
pub const ACTION_WINDOW_BOTTOM_HALF: &str = "window.bottom_half";
pub const ACTION_WINDOW_FIRST_THIRD: &str = "window.first_third";
pub const ACTION_WINDOW_CENTER_THIRD: &str = "window.center_third";
pub const ACTION_WINDOW_LAST_THIRD: &str = "window.last_third";
pub const ACTION_WINDOW_TOP_LEFT: &str = "window.top_left";
pub const ACTION_WINDOW_TOP_RIGHT: &str = "window.top_right";
pub const ACTION_WINDOW_BOTTOM_LEFT: &str = "window.bottom_left";
pub const ACTION_WINDOW_BOTTOM_RIGHT: &str = "window.bottom_right";
pub const ACTION_WINDOW_MAXIMIZE: &str = "window.maximize";
pub const ACTION_WINDOW_CENTER: &str = "window.center";
pub const ACTION_WINDOW_NEXT_DISPLAY: &str = "window.next_display";
pub const ACTION_WINDOW_PREV_DISPLAY: &str = "window.prev_display";
pub const ACTION_WINDOW_RESTORE: &str = "window.restore";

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
        reg.register(ActionSpec {
            id: ACTION_SCRATCHPAD_OPEN.into(),
            title: "打开草稿纸与文本工作台".into(),
            module_id: Some("builtin.scratchpad".into()),
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        reg.register(ActionSpec {
            id: ACTION_SNIPPETS_OPEN.into(),
            title: "管理常用语".into(),
            module_id: Some("builtin.snippets".into()),
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        reg.register(ActionSpec {
            id: ACTION_STASH_OPEN.into(),
            title: "展开侧边暂存格".into(),
            module_id: Some("builtin.stash".into()),
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        reg.register(ActionSpec {
            id: ACTION_LEXICON_OPEN.into(),
            title: "打开术语簿".into(),
            module_id: Some("builtin.lexicon".into()),
            default_hotkey: None,
            allow_global_hotkey: false,
        });
        for (id, title, hk) in [
            (ACTION_WINDOW_LEFT_HALF, "窗口左半屏", "Ctrl+Alt+Left"),
            (ACTION_WINDOW_RIGHT_HALF, "窗口右半屏", "Ctrl+Alt+Right"),
            (ACTION_WINDOW_TOP_HALF, "窗口上半屏", "Ctrl+Alt+Up"),
            (ACTION_WINDOW_BOTTOM_HALF, "窗口下半屏", "Ctrl+Alt+Down"),
            (ACTION_WINDOW_FIRST_THIRD, "窗口左三分之一", "Ctrl+Alt+D"),
            (ACTION_WINDOW_CENTER_THIRD, "窗口中三分之一", "Ctrl+Alt+F"),
            (ACTION_WINDOW_LAST_THIRD, "窗口右三分之一", "Ctrl+Alt+G"),
            (ACTION_WINDOW_TOP_LEFT, "窗口左上四分之一", "Ctrl+Alt+U"),
            (ACTION_WINDOW_TOP_RIGHT, "窗口右上四分之一", "Ctrl+Alt+I"),
            (ACTION_WINDOW_BOTTOM_LEFT, "窗口左下四分之一", "Ctrl+Alt+J"),
            (ACTION_WINDOW_BOTTOM_RIGHT, "窗口右下四分之一", "Ctrl+Alt+K"),
            (ACTION_WINDOW_MAXIMIZE, "窗口最大化", "Ctrl+Alt+Enter"),
            (ACTION_WINDOW_CENTER, "窗口居中", "Ctrl+Alt+C"),
            (
                ACTION_WINDOW_NEXT_DISPLAY,
                "移到下一显示器",
                "Ctrl+Alt+Meta+Right",
            ),
            (
                ACTION_WINDOW_PREV_DISPLAY,
                "移到上一显示器",
                "Ctrl+Alt+Meta+Left",
            ),
            (ACTION_WINDOW_RESTORE, "还原窗口原位置", "Ctrl+Alt+Backspace"),
        ] {
            reg.register(ActionSpec {
                id: id.into(),
                title: title.into(),
                module_id: Some("builtin.window_mgr".into()),
                default_hotkey: Some(hk.into()),
                allow_global_hotkey: true,
            });
        }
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
