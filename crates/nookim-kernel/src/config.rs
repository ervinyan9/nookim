use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::sync_io::{
    BundlePreview, DEFAULT_BUNDLE_FILENAME, ExportSummary, UnresolvedWorkspaceInfo,
    detect_candidate_dirs, detect_candidate_dirs_in_roots,
};

pub const CONFIG_SCHEMA_VERSION: u32 = 1;

pub const SHARED_CONFIG_SCHEMA_JSON: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://nookim.local/schema/shared.schema.json",
  "title": "Nookim SharedConfig",
  "description": "User preferences, appearance, theme/icon selection, and advanced UI/search tuning for Nookim (~/.nookim/shared.json).",
  "type": "object",
  "properties": {
    "$schema": { "type": "string" },
    "schema_version": { "type": "integer", "const": 1 },
    "appearance_mode": {
      "type": "string",
      "enum": ["system", "dark", "light"],
      "default": "system",
      "description": "Follow OS appearance or lock to dark/light."
    },
    "dark_theme": {
      "type": "string",
      "default": "smoked_titanium",
      "description": "Theme ID used in dark mode (built-in or file in ~/.nookim/themes/*.json)."
    },
    "light_theme": {
      "type": "string",
      "default": "anodized_silver",
      "description": "Theme ID used in light mode (built-in or file in ~/.nookim/themes/*.json)."
    },
    "theme": {
      "type": "string",
      "description": "Legacy active theme ID kept for backward compatibility."
    },
    "icon_pack": {
      "type": ["string", "null"],
      "default": null,
      "description": "Optional subfolder name under ~/.nookim/icons/ for overriding SVG icons."
    },
    "blur_to_hide": { "type": "boolean", "default": true },
    "clipboard_smart_suggest": { "type": "boolean", "default": true },
    "clipboard_excluded_apps": { "type": "array", "items": { "type": "string" } },
    "window_gap_px": { "type": "integer", "minimum": 0, "maximum": 32, "default": 0 },
    "ai_model_mirror": { "type": "string", "enum": ["modelscope", "huggingface", "custom"] },
    "ai_translate_tier": { "type": "string", "enum": ["hy-mt3-1.8b-q4_k_m", "hy-mt2-1.8b-2bit"] },
    "ai_idle_unload_secs": { "type": "integer", "minimum": 30, "maximum": 3600 },
    "link_auto_accept_trusted": { "type": "boolean" },
    "link_relay_confirm_mb": { "type": "integer", "minimum": 1 },
    "link_allowed_tunnel_ports": { "type": "array", "items": { "type": "integer" } },
    "sync_auto_enabled": { "type": "boolean" },
    "sync_include_platform_same_os": { "type": "boolean" },
    "lexicon_familiar_domains": { "type": "string" },
    "lexicon_provider": {
      "type": "string",
      "enum": ["gemini", "deepseek", "custom"],
      "default": "gemini"
    },
    "lexicon_base_url": { "type": "string", "default": "" },
    "lexicon_model": { "type": "string", "default": "" },
    "lexicon_provider_models": {
      "type": "object",
      "additionalProperties": {
        "type": "object",
        "properties": {
          "default_model": { "type": "string", "default": "" },
          "enabled_models": { "type": "array", "items": { "type": "string" } },
          "catalog_models": { "type": "array", "items": { "type": "string" } }
        }
      }
    },
    "lexicon_default_preset": { "type": "string", "default": "preset.business" },
    "lexicon_presets": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["id", "name", "system_angle", "slot1_label", "slot2_label"],
        "properties": {
          "id": { "type": "string" },
          "name": { "type": "string" },
          "system_angle": { "type": "string" },
          "slot1_label": { "type": "string" },
          "slot2_label": { "type": "string" }
        }
      }
    },
    "advanced": {
      "type": "object",
      "description": "Config-file-first power user & agent tuning knobs (not exposed as noisy UI sliders).",
      "properties": {
        "window_width_px": { "type": "integer", "minimum": 560, "maximum": 960, "default": 680 },
        "row_height_px": { "type": "integer", "minimum": 32, "maximum": 52, "default": 38 },
        "corner_radius_px": { "type": "integer", "minimum": 0, "maximum": 20, "default": 12 },
        "font_family": { "type": ["string", "null"], "default": null },
        "max_apps_hits": { "type": "integer", "minimum": 1, "maximum": 12, "default": 4 },
        "max_bookmark_hits": { "type": "integer", "minimum": 1, "maximum": 12, "default": 3 },
        "max_tool_hits": { "type": "integer", "minimum": 1, "maximum": 12, "default": 3 },
        "clipboard_fresh_secs": { "type": "integer", "minimum": 5, "maximum": 300, "default": 30 }
      }
    },
    "workspaces": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["id", "label"],
        "properties": {
          "id": { "type": "string" },
          "label": { "type": "string" },
          "alias": { "type": ["string", "null"] }
        }
      }
    },
    "quicklinks": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["id", "title", "url_template"],
        "properties": {
          "id": { "type": "string" },
          "title": { "type": "string" },
          "url_template": { "type": "string" },
          "keyword": { "type": ["string", "null"] }
        }
      }
    },
    "favorites": { "type": "array", "items": { "type": "string" } }
  }
}
"#;

pub const THEME_SCHEMA_JSON: &str = r#"{
  "$schema": "https://json-schema.org/draft/2020-12/schema",
  "$id": "https://nookim.local/schema/theme.schema.json",
  "title": "Nookim Custom Theme",
  "description": "Drop any *.json file matching this schema into ~/.nookim/themes/ to register a custom theme. Any omitted color inherits from base.",
  "type": "object",
  "required": ["id", "name", "base"],
  "properties": {
    "$schema": { "type": "string" },
    "id": { "type": "string", "pattern": "^[a-z0-9_-]+$" },
    "name": { "type": "string" },
    "description": { "type": "string", "default": "" },
    "base": { "type": "string", "enum": ["dark", "light"] },
    "author": { "type": ["string", "null"] },
    "icon_pack": { "type": ["string", "null"], "description": "Optional subfolder under ~/.nookim/icons/ bundled with this theme." },
    "colors": {
      "type": "object",
      "description": "Hex color tokens in #RRGGBB or #RRGGBBAA format.",
      "properties": {
        "window_bg": { "type": "string" },
        "elevated_bg": { "type": "string" },
        "footer_bg": { "type": "string" },
        "selected_bg": { "type": "string" },
        "keycap_bg": { "type": "string" },
        "keycap_border": { "type": "string" },
        "window_border": { "type": "string" },
        "specular_top": { "type": "string" },
        "selected_border": { "type": "string" },
        "hairline": { "type": "string" },
        "text_primary": { "type": "string" },
        "text_muted": { "type": "string" },
        "accent_metallic": { "type": "string" },
        "switch_on_bg": { "type": "string" },
        "switch_off_bg": { "type": "string" },
        "switch_knob": { "type": "string" },
        "signal_ok": { "type": "string" },
        "signal_err": { "type": "string" }
      }
    }
  }
}
"#;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("unsupported config schema version: {0}")]
    UnsupportedSchema(u32),
    #[error("unknown workspace id: {0}")]
    UnknownWorkspace(String),
    #[error("invalid workspace local path: {0}")]
    InvalidWorkspacePath(String),
}

pub type ConfigResult<T> = Result<T, ConfigError>;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LogicalWorkspace {
    pub id: String,
    pub label: String,
    pub alias: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quicklink {
    pub id: String,
    pub title: String,
    pub url_template: String,
    pub keyword: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LexiconPreset {
    pub id: String,
    pub name: String,
    pub system_angle: String,
    pub slot1_label: String,
    pub slot2_label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LexiconProviderModelsConfig {
    #[serde(default)]
    pub default_model: String,
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub catalog_models: Vec<String>,
}

pub fn default_lexicon_familiar_domains() -> String {
    "UI/交互设计、品牌 IP 策划、视频创作与剪辑、独立软件开发".into()
}

pub fn default_lexicon_provider() -> String {
    "gemini".into()
}

pub fn default_lexicon_default_preset() -> String {
    "preset.business".into()
}

pub fn default_lexicon_presets() -> Vec<LexiconPreset> {
    vec![
        LexiconPreset {
            id: "preset.business".into(),
            name: "业务账本".into(),
            system_angle: "站在真实商业流转、利益分账与风控实战视角拆解，讲清谁跟谁算账、卡在哪一环、异常如何逆向兜底，拒绝空泛百科定义".into(),
            slot1_label: "利益与链路".into(),
            slot2_label: "异常与逆向".into(),
        },
        LexiconPreset {
            id: "preset.ui".into(),
            name: "界面与交互".into(),
            system_angle: "站在桌面、Web 与移动端 UI 设计及动效工程视角拆解，给出精准组件/模式名、手势反馈节奏与滥用禁忌".into(),
            slot1_label: "触发与反馈".into(),
            slot2_label: "实现词与禁忌".into(),
        },
        LexiconPreset {
            id: "preset.growth".into(),
            name: "增长与商业化".into(),
            system_angle: "站在内容投放、用户转化与商业变现视角拆解，讲清分子分母真实计算口径与常见数据虚荣陷阱".into(),
            slot1_label: "计算口径".into(),
            slot2_label: "虚荣陷阱".into(),
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdvancedUiConfig {
    #[serde(default = "default_window_width_px")]
    pub window_width_px: u32,
    #[serde(default = "default_row_height_px")]
    pub row_height_px: u32,
    #[serde(default = "default_corner_radius_px")]
    pub corner_radius_px: u32,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default = "default_max_apps_hits")]
    pub max_apps_hits: usize,
    #[serde(default = "default_max_bookmark_hits")]
    pub max_bookmark_hits: usize,
    #[serde(default = "default_max_tool_hits")]
    pub max_tool_hits: usize,
    #[serde(default = "default_clipboard_fresh_secs")]
    pub clipboard_fresh_secs: u64,
}

impl Default for AdvancedUiConfig {
    fn default() -> Self {
        Self {
            window_width_px: default_window_width_px(),
            row_height_px: default_row_height_px(),
            corner_radius_px: default_corner_radius_px(),
            font_family: None,
            max_apps_hits: default_max_apps_hits(),
            max_bookmark_hits: default_max_bookmark_hits(),
            max_tool_hits: default_max_tool_hits(),
            clipboard_fresh_secs: default_clipboard_fresh_secs(),
        }
    }
}

impl AdvancedUiConfig {
    pub fn clamped(&self) -> Self {
        Self {
            window_width_px: self.window_width_px.clamp(560, 960),
            row_height_px: self.row_height_px.clamp(32, 52),
            corner_radius_px: self.corner_radius_px.clamp(0, 20),
            font_family: self
                .font_family
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            max_apps_hits: self.max_apps_hits.clamp(1, 12),
            max_bookmark_hits: self.max_bookmark_hits.clamp(1, 12),
            max_tool_hits: self.max_tool_hits.clamp(1, 12),
            clipboard_fresh_secs: self.clipboard_fresh_secs.clamp(5, 300),
        }
    }
}

/// 第 1 层：Shared（可跨端同步，仅表达逻辑意图，不含任何本机绝对路径与密钥）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedConfig {
    #[serde(rename = "$schema", default = "default_shared_schema_ref")]
    pub schema_uri: String,
    pub schema_version: u32,
    /// `system` | `dark` | `light`（空字符串表示从旧版本 `theme` 字段平滑迁移）
    #[serde(default)]
    pub appearance_mode: String,
    #[serde(default = "default_dark_theme")]
    pub dark_theme: String,
    #[serde(default = "default_light_theme")]
    pub light_theme: String,
    /// 兼容旧版本的当前主题标识
    #[serde(default = "default_dark_theme")]
    pub theme: String,
    #[serde(default)]
    pub icon_pack: Option<String>,
    pub blur_to_hide: bool,
    #[serde(default = "default_true")]
    pub clipboard_smart_suggest: bool,
    #[serde(default = "default_clipboard_excluded")]
    pub clipboard_excluded_apps: Vec<String>,
    #[serde(default)]
    pub window_gap_px: u32,
    #[serde(default = "default_ai_mirror")]
    pub ai_model_mirror: String,
    #[serde(default = "default_ai_translate_tier")]
    pub ai_translate_tier: String,
    #[serde(default = "default_ai_idle_unload_secs")]
    pub ai_idle_unload_secs: u64,
    #[serde(default = "default_true")]
    pub link_auto_accept_trusted: bool,
    #[serde(default = "default_link_relay_confirm_mb")]
    pub link_relay_confirm_mb: u64,
    #[serde(default = "default_allowed_tunnel_ports")]
    pub link_allowed_tunnel_ports: Vec<u16>,
    #[serde(default)]
    pub sync_auto_enabled: bool,
    #[serde(default)]
    pub sync_include_platform_same_os: bool,
    #[serde(default = "default_lexicon_familiar_domains")]
    pub lexicon_familiar_domains: String,
    #[serde(default = "default_lexicon_provider")]
    pub lexicon_provider: String,
    #[serde(default)]
    pub lexicon_base_url: String,
    #[serde(default, alias = "lexicon_gemini_model")]
    pub lexicon_model: String,
    #[serde(default)]
    pub lexicon_provider_models: BTreeMap<String, LexiconProviderModelsConfig>,
    #[serde(default = "default_lexicon_default_preset")]
    pub lexicon_default_preset: String,
    #[serde(default = "default_lexicon_presets")]
    pub lexicon_presets: Vec<LexiconPreset>,
    #[serde(default)]
    pub advanced: AdvancedUiConfig,
    pub workspaces: Vec<LogicalWorkspace>,
    pub quicklinks: Vec<Quicklink>,
    pub favorites: Vec<String>,
}

fn default_shared_schema_ref() -> String {
    "./schema/shared.schema.json".into()
}

fn default_dark_theme() -> String {
    "smoked_titanium".into()
}

fn default_light_theme() -> String {
    "anodized_silver".into()
}

fn default_window_width_px() -> u32 {
    680
}

fn default_row_height_px() -> u32 {
    38
}

fn default_corner_radius_px() -> u32 {
    12
}

fn default_max_apps_hits() -> usize {
    4
}

fn default_max_bookmark_hits() -> usize {
    3
}

fn default_max_tool_hits() -> usize {
    3
}

fn default_clipboard_fresh_secs() -> u64 {
    30
}

impl SharedConfig {
    pub fn normalize_appearance(&mut self) {
        if self.schema_uri.trim().is_empty() {
            self.schema_uri = default_shared_schema_ref();
        }
        if self.dark_theme.trim().is_empty() {
            self.dark_theme = default_dark_theme();
        }
        if self.light_theme.trim().is_empty() {
            self.light_theme = default_light_theme();
        }
        let mode = self.appearance_mode.trim().to_ascii_lowercase();
        match mode.as_str() {
            "system" | "dark" | "light" => {
                self.appearance_mode = mode;
            }
            _ => {
                if self.theme == "anodized_silver" || self.theme == "warm_paper" {
                    self.appearance_mode = "light".into();
                    self.light_theme = self.theme.clone();
                } else {
                    self.appearance_mode = "system".into();
                }
            }
        }
        self.advanced = self.advanced.clamped();
        let provider = self.lexicon_provider.trim().to_ascii_lowercase();
        self.lexicon_provider = match provider.as_str() {
            "gemini" | "deepseek" | "custom" => provider,
            _ => default_lexicon_provider(),
        };
        self.lexicon_base_url = self.lexicon_base_url.trim().to_string();
        self.lexicon_model = self.lexicon_model.trim().to_string();
        let mut normalized_provider_models: BTreeMap<String, LexiconProviderModelsConfig> =
            BTreeMap::new();
        for (raw_key, mut entry) in std::mem::take(&mut self.lexicon_provider_models) {
            let key = raw_key.trim().to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            entry.default_model = entry.default_model.trim().to_string();
            entry.enabled_models = dedup_trimmed_strings(entry.enabled_models);
            entry.catalog_models = dedup_trimmed_strings(entry.catalog_models);
            let slot = normalized_provider_models.entry(key).or_default();
            if slot.default_model.is_empty() && !entry.default_model.is_empty() {
                slot.default_model = entry.default_model;
            }
            for model in entry.enabled_models {
                if !slot.enabled_models.iter().any(|m| m == &model) {
                    slot.enabled_models.push(model);
                }
            }
            for model in entry.catalog_models {
                if !slot.catalog_models.iter().any(|m| m == &model) {
                    slot.catalog_models.push(model);
                }
            }
        }
        self.lexicon_provider_models = normalized_provider_models;
        if !self.lexicon_model.is_empty() {
            let entry = self
                .lexicon_provider_models
                .entry(self.lexicon_provider.clone())
                .or_default();
            if entry.default_model.is_empty() {
                entry.default_model = self.lexicon_model.clone();
                if !entry.catalog_models.iter().any(|m| m == &self.lexicon_model) {
                    entry.catalog_models.push(self.lexicon_model.clone());
                }
                if !entry.enabled_models.iter().any(|m| m == &self.lexicon_model) {
                    entry.enabled_models.push(self.lexicon_model.clone());
                }
            }
        }
        if self.lexicon_presets.is_empty() {
            self.lexicon_presets = default_lexicon_presets();
        }
        if !self
            .lexicon_presets
            .iter()
            .any(|p| p.id == self.lexicon_default_preset)
            && let Some(first) = self.lexicon_presets.first()
        {
            self.lexicon_default_preset = first.id.clone();
        }
    }
}

fn dedup_trimmed_strings(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in items {
        let trimmed = item.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn default_true() -> bool {
    true
}

fn default_ai_mirror() -> String {
    "modelscope".into()
}

fn default_ai_translate_tier() -> String {
    "hy-mt3-1.8b-q4_k_m".into()
}

fn default_ai_idle_unload_secs() -> u64 {
    180
}

fn default_link_relay_confirm_mb() -> u64 {
    20
}

fn default_allowed_tunnel_ports() -> Vec<u16> {
    vec![22]
}

fn default_clipboard_excluded() -> Vec<String> {
    vec![
        "1Password.exe".into(),
        "KeePass.exe".into(),
        "KeePassXC.exe".into(),
        "Bitwarden.exe".into(),
    ]
}

impl Default for SharedConfig {
    fn default() -> Self {
        Self {
            schema_uri: default_shared_schema_ref(),
            schema_version: CONFIG_SCHEMA_VERSION,
            appearance_mode: "system".into(),
            dark_theme: default_dark_theme(),
            light_theme: default_light_theme(),
            theme: default_dark_theme(),
            icon_pack: None,
            blur_to_hide: true,
            clipboard_smart_suggest: true,
            clipboard_excluded_apps: default_clipboard_excluded(),
            window_gap_px: 0,
            ai_model_mirror: default_ai_mirror(),
            ai_translate_tier: default_ai_translate_tier(),
            ai_idle_unload_secs: default_ai_idle_unload_secs(),
            link_auto_accept_trusted: true,
            link_relay_confirm_mb: default_link_relay_confirm_mb(),
            link_allowed_tunnel_ports: default_allowed_tunnel_ports(),
            sync_auto_enabled: false,
            sync_include_platform_same_os: false,
            lexicon_familiar_domains: default_lexicon_familiar_domains(),
            lexicon_provider: default_lexicon_provider(),
            lexicon_base_url: String::new(),
            lexicon_model: String::new(),
            lexicon_provider_models: BTreeMap::new(),
            lexicon_default_preset: default_lexicon_default_preset(),
            lexicon_presets: default_lexicon_presets(),
            advanced: AdvancedUiConfig::default(),
            workspaces: Vec::new(),
            quicklinks: vec![
                Quicklink {
                    id: "ql.github".into(),
                    title: "GitHub 搜索".into(),
                    url_template: "https://github.com/search?q={query}".into(),
                    keyword: Some("gh".into()),
                },
                Quicklink {
                    id: "ql.google".into(),
                    title: "Google 搜索".into(),
                    url_template: "https://www.google.com/search?q={query}".into(),
                    keyword: Some("g".into()),
                },
                Quicklink {
                    id: "ql.bilibili".into(),
                    title: "Bilibili 搜索".into(),
                    url_template: "https://search.bilibili.com/all?keyword={query}".into(),
                    keyword: Some("bl".into()),
                },
            ],
            favorites: Vec::new(),
        }
    }
}

/// 第 2 层：Platform（按 OS 隔离保存，如 platform-windows.json / platform-macos.json）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PlatformConfig {
    pub schema_version: u32,
    pub os: String,
    /// action_id -> canonical hotkey string (None 表示显式解绑)
    pub hotkeys: BTreeMap<String, Option<String>>,
    pub disabled_modules: Vec<String>,
    pub windows_mac_keymap_enabled: bool,
    pub keymap_excluded_apps: Vec<String>,
    #[serde(default)]
    pub ssh_terminal_app: Option<String>,
}

impl PlatformConfig {
    pub fn default_for_os(os: &str) -> Self {
        let is_windows = os.eq_ignore_ascii_case("windows");
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            os: os.to_ascii_lowercase(),
            hotkeys: BTreeMap::new(),
            disabled_modules: Vec::new(),
            windows_mac_keymap_enabled: false,
            keymap_excluded_apps: if is_windows {
                vec![
                    "mstsc.exe".into(),
                    "GameViewer.exe".into(),
                    "SunloginClient.exe".into(),
                    "ToDesk.exe".into(),
                ]
            } else {
                Vec::new()
            },
            ssh_terminal_app: None,
        }
    }
}

/// 第 3 层：Device（仅本机保存，严禁导出到跨端同步包，存放本机真实路径与本机临时覆盖）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeviceConfig {
    pub schema_version: u32,
    pub device_name: String,
    /// 逻辑工作区 ID -> 本机真实路径（如 `ws.nookim` -> `D:\project\nookim` 或 `~/projects/nookim`）
    pub workspace_paths: BTreeMap<String, String>,
    /// 当主热键（如 Alt+Space）被旧工具临时占用时的本机备用热键
    pub fallback_launcher_hotkey: Option<String>,
    #[serde(default)]
    pub ai_custom_mirror_url: Option<String>,
    #[serde(default)]
    pub link_custom_relay_url: Option<String>,
    #[serde(default)]
    pub sync_mailbox_dir: Option<String>,
    #[serde(default)]
    pub sync_mailbox_url: Option<String>,
    #[serde(default)]
    pub lexicon_proxy_url: Option<String>,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "local-device".into());
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            device_name: host,
            workspace_paths: BTreeMap::new(),
            fallback_launcher_hotkey: Some("Ctrl+Alt+Space".into()),
            ai_custom_mirror_url: None,
            link_custom_relay_url: None,
            sync_mailbox_dir: None,
            sync_mailbox_url: None,
            lexicon_proxy_url: None,
        }
    }
}

/// 跨端导出/导入包：仅包含 Shared + Platform，显式隔离 Device 本地路径与 Secrets 密钥层。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigExportBundle {
    pub schema_version: u32,
    pub shared: SharedConfig,
    pub platform: PlatformConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportReport {
    /// 导入后需要本机重绑真实路径的逻辑工作区 ID 列表
    pub missing_workspace_bindings: Vec<String>,
}

/// 四层配置管理服务（第 4 层 Secrets 走 OS Keychain / DPAPI，不落入此类普通 JSON 文件）。
#[derive(Debug, Clone)]
pub struct ConfigService {
    pub(crate) dir: PathBuf,
    pub(crate) os_key: String,
    pub shared: SharedConfig,
    pub platform: PlatformConfig,
    pub device: DeviceConfig,
}

impl ConfigService {
    pub fn load_or_create(dir: impl Into<PathBuf>, os_name: &str) -> ConfigResult<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        let os_key = os_name.to_ascii_lowercase();

        let mut shared: SharedConfig =
            read_json_or_default(&dir.join("shared.json"), SharedConfig::default)?;
        shared.normalize_appearance();
        let platform: PlatformConfig = read_json_or_default(
            &dir.join(format!("platform-{os_key}.json")),
            || PlatformConfig::default_for_os(&os_key),
        )?;
        let device: DeviceConfig =
            read_json_or_default(&dir.join("device.local.json"), DeviceConfig::default)?;

        let svc = Self {
            dir,
            os_key,
            shared,
            platform,
            device,
        };
        svc.ensure_agent_dirs_and_schemas();
        svc.save_all()?;
        Ok(svc)
    }

    pub fn config_dir(&self) -> &Path {
        &self.dir
    }

    pub fn reload_from_disk(&mut self) -> ConfigResult<()> {
        let mut shared: SharedConfig =
            read_json_or_default(&self.dir.join("shared.json"), SharedConfig::default)?;
        shared.normalize_appearance();
        let platform: PlatformConfig = read_json_or_default(
            &self.dir.join(format!("platform-{}.json", self.os_key)),
            || PlatformConfig::default_for_os(&self.os_key),
        )?;
        let device: DeviceConfig =
            read_json_or_default(&self.dir.join("device.local.json"), DeviceConfig::default)?;
        self.shared = shared;
        self.platform = platform;
        self.device = device;
        Ok(())
    }

    pub fn ensure_agent_dirs_and_schemas(&self) {
        let _ = fs::create_dir_all(self.dir.join("themes"));
        let _ = fs::create_dir_all(self.dir.join("icons"));
        let schema_dir = self.dir.join("schema");
        if fs::create_dir_all(&schema_dir).is_ok() {
            let _ = fs::write(
                schema_dir.join("shared.schema.json"),
                SHARED_CONFIG_SCHEMA_JSON,
            );
            let _ = fs::write(schema_dir.join("theme.schema.json"), THEME_SCHEMA_JSON);
        }
    }

    pub fn migrate_legacy_dir_if_needed(target_dir: &Path, legacy_dir: &Path) {
        if target_dir == legacy_dir
            || target_dir.join("shared.json").exists()
            || !legacy_dir.join("shared.json").exists()
        {
            return;
        }
        if fs::create_dir_all(target_dir).is_err() {
            return;
        }
        if let Ok(entries) = fs::read_dir(legacy_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file()
                    && path.extension().and_then(|e| e.to_str()) == Some("json")
                    && let Some(name) = path.file_name()
                {
                    let dst = target_dir.join(name);
                    if !dst.exists() {
                        let _ = fs::copy(&path, &dst);
                    }
                }
            }
        }
    }

    pub fn save_all(&self) -> ConfigResult<()> {
        write_json_atomic(&self.dir.join("shared.json"), &self.shared)?;
        write_json_atomic(
            &self.dir.join(format!("platform-{}.json", self.os_key)),
            &self.platform,
        )?;
        write_json_atomic(&self.dir.join("device.local.json"), &self.device)?;
        Ok(())
    }

    pub fn export_bundle(&self) -> ConfigExportBundle {
        ConfigExportBundle {
            schema_version: CONFIG_SCHEMA_VERSION,
            shared: self.shared.clone(),
            platform: self.platform.clone(),
        }
    }

    /// 导入跨端配置包：更新 Shared，仅当目标 OS 匹配时应用 Platform；自动检测需重绑的本机路径。
    pub fn import_bundle(&mut self, bundle: ConfigExportBundle) -> ConfigResult<ImportReport> {
        crate::sync_io::validate_bundle_schema(&bundle)?;
        self.shared = bundle.shared;
        if bundle.platform.os.eq_ignore_ascii_case(&self.os_key) {
            self.platform = bundle.platform;
        }
        self.save_all()?;

        let missing = self.unresolved_workspaces();
        Ok(ImportReport {
            missing_workspace_bindings: missing,
        })
    }

    pub(crate) fn has_valid_local_binding(&self, workspace_id: &str) -> bool {
        self.device
            .workspace_paths
            .get(workspace_id)
            .is_some_and(|p| crate::sync_io::is_valid_local_dir(p))
    }

    pub fn unresolved_workspaces(&self) -> Vec<String> {
        self.shared
            .workspaces
            .iter()
            .filter(|ws| !self.has_valid_local_binding(&ws.id))
            .map(|ws| ws.id.clone())
            .collect()
    }
}

fn read_json_or_default<T, F>(path: &Path, default_fn: F) -> ConfigResult<T>
where
    T: for<'de> Deserialize<'de>,
    F: FnOnce() -> T,
{
    if !path.exists() {
        return Ok(default_fn());
    }
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> ConfigResult<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let payload = serde_json::to_string_pretty(value)?;
    let tmp = temp_file_path(path);
    fs::write(&tmp, payload)?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn temp_file_path(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("config"));
    name.push(".tmp");
    path.with_file_name(name)
}
