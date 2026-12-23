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

/// 第 1 层：Shared（可跨端同步，仅表达逻辑意图，不含任何本机绝对路径与密钥）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedConfig {
    pub schema_version: u32,
    /// `smoked_titanium` | `anodized_silver`
    pub theme: String,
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
    pub workspaces: Vec<LogicalWorkspace>,
    pub quicklinks: Vec<Quicklink>,
    pub favorites: Vec<String>,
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
            schema_version: CONFIG_SCHEMA_VERSION,
            theme: "smoked_titanium".into(),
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

        let shared: SharedConfig =
            read_json_or_default(&dir.join("shared.json"), SharedConfig::default)?;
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
        svc.save_all()?;
        Ok(svc)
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
