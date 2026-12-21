use serde::{Deserialize, Serialize};

/// 跨平台系统修饰键集合（按稳定顺序规范化，避免 Ctrl+Alt 与 Alt+Ctrl 判定不一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HotkeyModifier {
    Ctrl,
    Alt,
    Shift,
    Meta,
}

impl HotkeyModifier {
    pub fn parse(token: &str) -> Option<Self> {
        match token.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => Some(Self::Ctrl),
            "alt" | "opt" | "option" => Some(Self::Alt),
            "shift" => Some(Self::Shift),
            "cmd" | "command" | "super" | "win" | "meta" | "⌘" => Some(Self::Meta),
            _ => None,
        }
    }

    pub fn canonical_label(self) -> &'static str {
        match self {
            Self::Ctrl => "Ctrl",
            Self::Alt => "Alt",
            Self::Shift => "Shift",
            Self::Meta => "Meta",
        }
    }

    pub fn display_label(self, is_macos: bool) -> &'static str {
        match (self, is_macos) {
            (Self::Ctrl, true) => "⌃",
            (Self::Alt, true) => "⌥",
            (Self::Shift, true) => "⇧",
            (Self::Meta, true) => "⌘",
            (Self::Ctrl, false) => "Ctrl",
            (Self::Alt, false) => "Alt",
            (Self::Shift, false) => "Shift",
            (Self::Meta, false) => "Win",
        }
    }
}

/// 规范化后的快捷键表达式（如 `Alt+Space`、`Ctrl+Shift+V`）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub modifiers: Vec<HotkeyModifier>,
    pub key: String,
}

impl HotkeySpec {
    /// 解析快捷键字符串（支持 `Alt+Space`、`Ctrl+Shift+V`、`Cmd+,` 等）。
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut modifiers = Vec::new();
        let mut key: Option<String> = None;

        for part in trimmed.split('+') {
            let token = part.trim();
            if token.is_empty() {
                continue;
            }
            if let Some(m) = HotkeyModifier::parse(token) {
                if !modifiers.contains(&m) {
                    modifiers.push(m);
                }
            } else {
                if key.is_some() {
                    return None;
                }
                key = Some(normalize_key_name(token));
            }
        }

        let key = key?;
        modifiers.sort();
        Some(Self { modifiers, key })
    }

    /// 序列化为跨平台规范字符串（用于配置落盘与冲突比对）。
    pub fn canonical(&self) -> String {
        let mut parts: Vec<&str> = self
            .modifiers
            .iter()
            .map(|m| m.canonical_label())
            .collect();
        parts.push(&self.key);
        parts.join("+")
    }

    /// 渲染给用户的平台习惯按键文案（Windows: `Alt+Space`, macOS: `⌥Space`）。
    pub fn display(&self, is_macos: bool) -> String {
        if is_macos {
            let mut out = String::new();
            for m in &self.modifiers {
                out.push_str(m.display_label(true));
            }
            out.push_str(&self.key);
            out
        } else {
            let mut parts: Vec<&str> = self
                .modifiers
                .iter()
                .map(|m| m.display_label(false))
                .collect();
            parts.push(&self.key);
            parts.join("+")
        }
    }
}

fn normalize_key_name(token: &str) -> String {
    let lower = token.trim().to_ascii_lowercase();
    match lower.as_str() {
        "space" | " " | "spacebar" => "Space".into(),
        "esc" | "escape" => "Esc".into(),
        "enter" | "return" => "Enter".into(),
        "tab" => "Tab".into(),
        "backspace" | "bksp" => "Backspace".into(),
        "delete" | "del" => "Delete".into(),
        "up" | "arrowup" => "Up".into(),
        "down" | "arrowdown" => "Down".into(),
        "left" | "arrowleft" => "Left".into(),
        "right" | "arrowright" => "Right".into(),
        "comma" | "," => ",".into(),
        "period" | "." => ".".into(),
        "slash" | "/" => "/".into(),
        "semicolon" | ";" => ";".into(),
        other if other.len() == 1 => other.to_ascii_uppercase(),
        other if other.starts_with('f') && other[1..].chars().all(|c| c.is_ascii_digit()) => {
            other.to_ascii_uppercase()
        }
        other => other.to_string(),
    }
}

/// 内核级稳定动作注册声明（贯通搜索、动作菜单、全局热键与系统托盘）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActionSpec {
    pub id: String,
    pub title: String,
    pub module_id: Option<String>,
    pub default_hotkey: Option<String>,
    pub allow_global_hotkey: bool,
}

/// 四层快捷键冲突分类（对齐 docs/v1-baseline.md 契约 1）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyConflictKind {
    /// ① Nookim 内部动作冲突
    InternalAction {
        action_id: String,
        action_title: String,
    },
    /// ② 操作系统保留组合键
    SystemReserved(String),
    /// ③ 外部应用占用（OS 全局注册失败）
    ExternalOccupied(String),
    /// ④ 与 Windows Mac Command 键位层语义冲突
    MacKeymapCollision(String),
}

impl HotkeyConflictKind {
    pub fn summary(&self) -> String {
        match self {
            Self::InternalAction { action_title, .. } => {
                format!("与 Nookim 动作「{action_title}」冲突")
            }
            Self::SystemReserved(reason) => format!("系统保留快捷键（{reason}）"),
            Self::ExternalOccupied(reason) => format!("已被其他软件占用（{reason}）"),
            Self::MacKeymapCollision(reason) => format!("与 Windows Mac 键位层冲突（{reason}）"),
        }
    }
}

/// 单个动作的快捷键当前注册态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum HotkeyRegistrationState {
    Unbound,
    Registered,
    SuspendedByModuleDisabled,
    Conflict(HotkeyConflictKind),
}

/// 托盘图标三态（对应品牌规范方案 C · 定位止挡 Register）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrayState {
    Normal,
    Paused,
    Attention,
}
