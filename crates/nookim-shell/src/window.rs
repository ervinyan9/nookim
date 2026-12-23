use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, App, AppContext, Bounds, BoxShadow, Context, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit,
    ParentElement, Pixels, Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Subscription, UTF16Selection, Window, WindowAppearance,
    WindowBackgroundAppearance, WindowBounds, WindowControlArea, WindowKind, WindowOptions, canvas,
    div, img, prelude::FluentBuilder, px, size, svg,
};
use mod_clipboard::ClipboardHandle;
use mod_clipboard::smart::{
    ClipboardKind, format_json_compact, format_json_pretty, parse_and_convert_color,
    parse_unix_timestamp,
};
use mod_clipboard::store::ClipboardRecord;
use mod_config_sync::ConfigSyncHandle;
use mod_launcher::{LauncherHandle, QuicklinkItem, WorkspaceItem};
use mod_lexicon::{
    GeminiKeySource, LexiconHandle, LexiconProvider, clear_provider_api_key,
    effective_provider_catalog, effective_provider_default_model,
    effective_provider_enabled_models, fetch_provider_models, provider_key_source,
    resolve_provider_api_key, save_provider_api_key,
};
use mod_model_hub::{ModelAssetId, ModelHubHandle, ModelMirror};
use mod_ocr_translate::{OcrTranslateHandle, strip_translate_prefix};
use mod_peer_link::PeerLinkHandle;
use mod_proc::ProcHandle;
use mod_scratchpad::{ContextAction, MAX_TABS, ScratchpadHandle, apply_action};
use mod_snippets::{SnippetItem, SnippetsHandle};
use mod_ssh::SshHandle;
use mod_stash::StashHandle;
use mod_window_mgr::{WindowMgrHandle, WindowSnapAction};
use nookim_kernel::{
    ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_SCREENSHOT_CAPTURE, ActionRegistry,
    AdvancedUiConfig, ConfigService, HotkeyRegistry, LexiconPreset, LogicalWorkspace,
    ModuleSnapshot, ModuleState, ModuleSupervisor, Quicklink, default_lexicon_familiar_domains,
};
use nookim_platform::{
    FrontmostWindowSnapshot, KeymapHostHandle, KeymapRuntimeState, PlatformDaemonHandle,
    PlatformEvent, PlatformHal, capture_active_monitor, configure_floating_window,
    fetch_local_temp_short, hide_native_window, is_autostart_enabled, local_clock_label,
    resize_floating_window, set_autostart_enabled, show_and_focus_native_window,
};
use nookim_sdk::{
    ActionOutcome, HotkeyModifier, HotkeySpec, Payload, QueryHit, RowSignal, TrayState,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::assets::{NookimAssets, resolve_icon_path};
use crate::capture_overlay::open_capture_overlay;
use crate::lexicon_view::LexiconViewState;
use crate::motion::NookimMotion;
use crate::ocr_translate_view::{OcrTranslateViewState, drain_shell_image_requests};
use crate::snippets_view::SnippetEditorDraft;
use crate::stash_view::{StashEdgeWindow, open_stash_edge_window};
use crate::theme::{AppearanceMode, NookimTheme, ThemeMode, ThemeRegistry};
use crate::toast::{ToastKind, ToastState, render_toast_pill};

const WINDOW_WIDTH: f32 = 680.0;
const COLLAPSED_HEIGHT: f32 = 54.0;
/// Windows 透明画布预留 8px 纵向动效余量；macOS 原生 NSPanel 自带圆角与阴影框，必须严丝合缝零余量。
const HWND_MOTION_MARGIN: f32 = if cfg!(target_os = "macos") { 0.0 } else { 8.0 };
const FOOTER_HEIGHT: f32 = 36.0;
const ROW_STEP_HEIGHT: f32 = 40.0;
const STAGE_PADDING_Y: f32 = 16.0;
const SETTINGS_HEIGHT: f32 = 520.0;
const CLIPBOARD_HEIGHT: f32 = 420.0;
const SCRATCHPAD_HEIGHT: f32 = 460.0;
const SNIPPETS_HEIGHT: f32 = 420.0;
const LEXICON_HEIGHT: f32 = 480.0;
const OCR_TRANSLATE_HEIGHT: f32 = 404.0;
const PEER_LINK_HEIGHT: f32 = 440.0;

pub struct ShellRuntime {
    pub supervisor: Arc<Mutex<ModuleSupervisor>>,
    pub config: Arc<Mutex<ConfigService>>,
    pub actions: Arc<Mutex<ActionRegistry>>,
    pub hotkeys: Arc<Mutex<HotkeyRegistry>>,
    pub platform: Arc<dyn PlatformHal>,
    pub daemon: Arc<PlatformDaemonHandle>,
    pub launcher: LauncherHandle,
    pub clipboard: ClipboardHandle,
    pub window_mgr: WindowMgrHandle,
    pub ssh: SshHandle,
    pub scratchpad: ScratchpadHandle,
    pub snippets: SnippetsHandle,
    pub stash: StashHandle,
    pub lexicon: LexiconHandle,
    pub model_hub: ModelHubHandle,
    pub ocr_translate: OcrTranslateHandle,
    pub peer_link: PeerLinkHandle,
    pub proc: ProcHandle,
    pub config_sync: ConfigSyncHandle,
    pub keymap: Arc<KeymapHostHandle>,
    pub config_dir: PathBuf,
}

const HOME_TOOL_BAR_HEIGHT: f32 = 68.0;
const HOME_FRESH_CLIP_HEIGHT: f32 = 58.0;
const CALC_HERO_HEIGHT: f32 = 72.0;
const GROUP_HEADER_HEIGHT: f32 = 22.0;
pub(crate) const PROC_TAB_BAR_HEIGHT: f32 = 40.0;
const PROC_SCOPE_HEIGHT: f32 = 480.0;
const TRANSLATE_SCOPE_HEIGHT: f32 = 92.0;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ParsedProcRow {
    pub(crate) port: Option<String>,
    pub(crate) name: String,
    pub(crate) runtime: Option<String>,
    pub(crate) extra_ports: Option<String>,
    pub(crate) memory: Option<String>,
    pub(crate) is_heavy_mem: bool,
    pub(crate) pid: Option<String>,
    pub(crate) is_orphan: bool,
}

pub(crate) fn parse_proc_row(hit: &QueryHit) -> ParsedProcRow {
    let raw_title = hit.title.trim();
    let (port, rest_title) = if let Some(after_colon) = raw_title.strip_prefix(':')
        && let Some((port_digits, rest)) = after_colon.split_once(" · ")
        && !port_digits.is_empty()
        && port_digits.bytes().all(|b| b.is_ascii_digit())
    {
        (Some(format!(":{port_digits}")), rest.trim())
    } else {
        (None, raw_title)
    };

    let (name, runtime) = if let Some(open_idx) = rest_title.rfind(" (")
        && rest_title.ends_with(')')
    {
        let candidate_name = rest_title[..open_idx].trim();
        let candidate_rt = rest_title[open_idx + 2..rest_title.len() - 1].trim();
        if !candidate_name.is_empty()
            && !candidate_rt.is_empty()
            && !candidate_rt.contains(['(', ')'])
        {
            (candidate_name.to_string(), Some(candidate_rt.to_string()))
        } else {
            (rest_title.to_string(), None)
        }
    } else {
        (rest_title.to_string(), None)
    };

    let mut pid = None;
    let mut extra_ports = None;
    let mut memory = None;
    let mut is_heavy_mem = false;
    let mut is_orphan = hit.signal == RowSignal::Warn;

    if let Some(meta) = hit.meta.as_deref() {
        for part in meta.split(" · ").map(str::trim).filter(|s| !s.is_empty()) {
            if part.starts_with("PID ") {
                pid = Some(part.to_string());
            } else if let Some(num) = part.strip_prefix('+').and_then(|s| s.strip_suffix("端口"))
            {
                let clean = num.trim();
                if !clean.is_empty() {
                    extra_ports = Some(format!("+{clean}"));
                }
            } else if part.ends_with(" MB") || part.ends_with(" GB") {
                if part.ends_with(" GB") {
                    is_heavy_mem = true;
                } else if let Some(num_str) = part.strip_suffix(" MB")
                    && let Ok(val) = num_str.trim().trim_start_matches('<').parse::<f64>()
                    && val >= 500.0
                {
                    is_heavy_mem = true;
                }
                memory = Some(part.to_string());
            } else if part == "孤儿" {
                is_orphan = true;
            }
        }
    }

    ParsedProcRow {
        port,
        name,
        runtime,
        extra_ports,
        memory,
        is_heavy_mem,
        pid,
        is_orphan,
    }
}

#[cfg(test)]
fn shorten_home_for_footer(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return None;
    }
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let h = home.trim_end_matches(['/', '\\']);
        if !h.is_empty() {
            if trimmed == h {
                return None;
            }
            if let Some(rest) = trimmed.strip_prefix(h)
                && (rest.starts_with('/') || rest.starts_with('\\'))
            {
                return Some(format!("~{rest}"));
            }
        }
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
fn selected_proc_footer_context(hit: &QueryHit) -> String {
    let url_short = hit.inline_answer.as_deref().map(|u| {
        u.strip_prefix("http://")
            .or_else(|| u.strip_prefix("https://"))
            .unwrap_or(u)
            .to_string()
    });
    let cwd_short = hit
        .secondary_actions
        .iter()
        .find_map(|a| a.id.strip_prefix("open_cwd::"))
        .and_then(shorten_home_for_footer);

    match (url_short, cwd_short) {
        (Some(u), Some(dir)) => truncate_chars(&format!("{u} · {dir}"), 52),
        (Some(u), None) => u,
        (None, Some(dir)) => truncate_chars(&dir, 52),
        (None, None) => String::new(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ProcFilterTab {
    Listening,
    Heavy,
    All,
}

impl ProcFilterTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Listening => "监听中",
            Self::Heavy => "高占用",
            Self::All => "全部",
        }
    }

    fn query_prefix(self) -> &'static str {
        match self {
            Self::Listening => "proc",
            Self::Heavy => "proc @heavy",
            Self::All => "proc @all",
        }
    }
}

const CONFIRM_PROMPT_TTL: Duration = Duration::from_millis(5000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingConfirmAction {
    pub(crate) module_id: String,
    pub(crate) action_id: String,
    pub(crate) label: String,
    pub(crate) target_title: String,
    pub(crate) armed_at: Instant,
    pub(crate) epoch: u64,
}

fn compact_confirm_prompt(action_id: &str, label: &str) -> &'static str {
    if action_id.starts_with("kill_tree::") || label.contains("结束") || label.contains("终止") {
        "确认结束"
    } else if label.contains("删除") || label.contains("移除") || label.contains("清空") {
        "确认删除"
    } else if action_id == "run_cmd" || label.contains("运行") || label.contains("执行") {
        "确认运行"
    } else {
        "是否确认"
    }
}

fn confirm_prompt_icon(action_id: &str, label: &str) -> &'static str {
    if action_id.starts_with("kill_tree::")
        || label.contains("结束")
        || label.contains("终止")
        || label.contains("删除")
        || label.contains("移除")
        || label.contains("清空")
    {
        "icons/trash.svg"
    } else {
        "icons/alert-triangle.svg"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LauncherScope {
    All,
    Ssh,
    Ports,
    Translate,
}

impl LauncherScope {
    fn label(self) -> &'static str {
        match self {
            Self::All => "",
            Self::Ssh => "SSH",
            Self::Ports => "进程",
            Self::Translate => "翻译",
        }
    }

    fn icon_path(self) -> &'static str {
        match self {
            Self::All => "icons/search.svg",
            Self::Ssh => "icons/terminal.svg",
            Self::Ports => "icons/sliders.svg",
            Self::Translate => "icons/translate.svg",
        }
    }

    fn placeholder(self) -> &'static str {
        match self {
            Self::All => "搜索应用、网址、命令或算式…",
            Self::Ssh => "输入主机别名或 IP…",
            Self::Ports => "输入端口、进程名或 PID…",
            Self::Translate => "输入文本…",
        }
    }
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    let clean = text.replace(['\r', '\n'], " ");
    let trimmed = clean.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{prefix}…")
}

fn parse_scope_transition(raw: &str) -> Option<LauncherScope> {
    let lower = raw.to_ascii_lowercase();
    if lower == "ssh " {
        Some(LauncherScope::Ssh)
    } else if lower == "port " || lower == "proc " || raw == "进程 " || raw == "端口 " {
        Some(LauncherScope::Ports)
    } else if lower == "fy " || lower == "fanyi " || raw == "翻译 " {
        Some(LauncherScope::Translate)
    } else {
        None
    }
}

fn is_explicit_prefix_query(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('>')
        || trimmed.starts_with(':')
        || trimmed.starts_with('?')
        || trimmed.starts_with('？')
    {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "bm ", "书签 ", "cb", "clip", "剪贴板", "jtb", "proc", "port", "kill", "进程", "端口",
        "ssh", "gh ", "sp", "sc", "草稿纸", "sn", "常用语", "st", "暂存格", "fy", "fanyi", "翻译", "ocr",
        "识字", "link", "drop", "隔空", "sync", "同步", "win", "分屏", "shuyu", "shuyubu", "syb",
        "lexicon", "lex", "term", "术语", "术语簿", "词典", "反查",
    ];
    PREFIXES.iter().any(|p| {
        if p.ends_with(' ') {
            lower.starts_with(p) || trimmed.starts_with(p)
        } else {
            lower == *p
                || lower
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
                || trimmed
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with(char::is_whitespace))
        }
    })
}

fn hit_group_kind(hit: &QueryHit) -> u8 {
    if hit.module_id == "builtin.calculator" {
        0
    } else if hit.module_id == "builtin.launcher" {
        if hit.icon == "bookmark" || hit.icon == "bm" {
            2
        } else {
            1
        }
    } else {
        3
    }
}

fn config_dir_fingerprint(config_dir: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let hash_file = |p: &Path, h: &mut std::collections::hash_map::DefaultHasher| {
        if let Ok(meta) = std::fs::metadata(p) {
            p.hash(h);
            meta.len().hash(h);
            if let Ok(m) = meta.modified()
                && let Ok(dur) = m.duration_since(std::time::UNIX_EPOCH)
            {
                dur.as_nanos().hash(h);
            }
        }
    };
    for name in [
        "shared.json",
        "platform-macos.json",
        "platform-windows.json",
        "device.local.json",
    ] {
        hash_file(&config_dir.join(name), &mut hasher);
    }
    for sub in ["themes", "icons"] {
        let dir = config_dir.join(sub);
        if let Ok(rd) = std::fs::read_dir(&dir) {
            let mut items: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            items.sort();
            for p in items {
                if p.is_file() {
                    hash_file(&p, &mut hasher);
                } else if p.is_dir()
                    && let Ok(sub_rd) = std::fs::read_dir(&p)
                {
                    let mut sub_items: Vec<PathBuf> = sub_rd.flatten().map(|e| e.path()).collect();
                    sub_items.sort();
                    for sp in sub_items {
                        if sp.is_file() {
                            hash_file(&sp, &mut hasher);
                        }
                    }
                }
            }
        }
    }
    hasher.finish()
}

fn is_dark_appearance(appearance: WindowAppearance) -> bool {
    matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    )
}

fn partition_launcher_hits(
    hits: Vec<QueryHit>,
    scope: LauncherScope,
    raw_query: &str,
    advanced: &AdvancedUiConfig,
) -> Vec<QueryHit> {
    match scope {
        LauncherScope::Ssh => hits
            .into_iter()
            .filter(|h| h.module_id == "builtin.ssh")
            .take(7)
            .collect(),
        LauncherScope::Ports => hits
            .into_iter()
            .filter(|h| h.module_id == "builtin.proc")
            .collect(),
        LauncherScope::Translate => Vec::new(),
        LauncherScope::All => {
            if is_explicit_prefix_query(raw_query) {
                return hits.into_iter().take(7).collect();
            }
            let mut calc = Vec::new();
            let mut apps_dirs = Vec::new();
            let mut bookmarks = Vec::new();
            let mut tools = Vec::new();
            for hit in hits {
                match hit_group_kind(&hit) {
                    0 => {
                        if calc.is_empty() {
                            calc.push(hit);
                        }
                    }
                    1 => {
                        if apps_dirs.len() < advanced.max_apps_hits {
                            apps_dirs.push(hit);
                        }
                    }
                    2 => {
                        if bookmarks.len() < advanced.max_bookmark_hits {
                            bookmarks.push(hit);
                        }
                    }
                    _ => {
                        if tools.len() < advanced.max_tool_hits {
                            tools.push(hit);
                        }
                    }
                }
            }
            let mut ordered = Vec::with_capacity(
                calc.len() + apps_dirs.len() + bookmarks.len() + tools.len(),
            );
            ordered.extend(calc);
            ordered.extend(apps_dirs);
            ordered.extend(bookmarks);
            ordered.extend(tools);
            ordered
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveView {
    Launcher,
    Clipboard,
    Scratchpad,
    Snippets,
    Lexicon,
    OcrTranslate,
    PeerLink,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Hotkeys,
    Catalog,
    WindowSnap,
    Clipboard,
    Ssh,
    Lexicon,
    OcrTranslate,
    SyncData,
    Advanced,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LexiconSubTab {
    Service,
    ProfileLibrary,
}

impl SettingsTab {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => "外观与常规",
            Self::Hotkeys => "快捷键",
            Self::Catalog => "搜索与入口",
            Self::WindowSnap => "窗口分屏",
            Self::Clipboard => "剪贴板",
            Self::Ssh => "SSH",
            Self::Lexicon => "术语簿",
            Self::OcrTranslate => "识字与翻译",
            Self::SyncData => "同步与备份",
            Self::Advanced => "高级与配置",
        }
    }

    pub(crate) fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Hotkeys => "icons/command.svg",
            Self::Catalog => "icons/folder.svg",
            Self::WindowSnap => "icons/split.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::Ssh => "icons/terminal.svg",
            Self::Lexicon => "icons/bookmark.svg",
            Self::OcrTranslate => "icons/translate.svg",
            Self::SyncData => "icons/laptop.svg",
            Self::Advanced => "icons/sliders.svg",
        }
    }

    pub(crate) fn required_module_id(self) -> Option<&'static str> {
        match self {
            Self::WindowSnap => Some("builtin.window_mgr"),
            Self::Clipboard => Some("builtin.clipboard"),
            Self::Ssh => Some("builtin.ssh"),
            Self::Lexicon => Some("builtin.lexicon"),
            Self::OcrTranslate => Some("builtin.ocr_translate"),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsDraftKind {
    WorkspacePath,
    QuicklinkUrl,
    ClipboardExcludedApp,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    KeymapExcludedApp,
    LexiconFamiliarDomains,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum LexiconDirectField {
    ApiKey,
    BaseUrl,
    AddModel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PresetDraftField {
    Name,
    SystemAngle,
    Slot1,
    Slot2,
}

#[derive(Debug, Clone)]
pub(crate) struct LexiconPresetDraft {
    pub(crate) name: String,
    pub(crate) system_angle: String,
    pub(crate) slot1_label: String,
    pub(crate) slot2_label: String,
    pub(crate) active_field: PresetDraftField,
}

impl LexiconPresetDraft {
    pub(crate) fn active_text(&self) -> &str {
        match self.active_field {
            PresetDraftField::Name => &self.name,
            PresetDraftField::SystemAngle => &self.system_angle,
            PresetDraftField::Slot1 => &self.slot1_label,
            PresetDraftField::Slot2 => &self.slot2_label,
        }
    }

    pub(crate) fn active_text_mut(&mut self) -> &mut String {
        match self.active_field {
            PresetDraftField::Name => &mut self.name,
            PresetDraftField::SystemAngle => &mut self.system_angle,
            PresetDraftField::Slot1 => &mut self.slot1_label,
            PresetDraftField::Slot2 => &mut self.slot2_label,
        }
    }

    pub(crate) fn cycle_field(&mut self) {
        self.active_field = match self.active_field {
            PresetDraftField::Name => PresetDraftField::SystemAngle,
            PresetDraftField::SystemAngle => PresetDraftField::Slot1,
            PresetDraftField::Slot1 => PresetDraftField::Slot2,
            PresetDraftField::Slot2 => PresetDraftField::Name,
        };
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SettingsInlineDraft {
    pub(crate) kind: SettingsDraftKind,
    pub(crate) value: String,
}

fn build_shell_settings_hits(raw_query: &str, config_dir: &Path) -> Vec<QueryHit> {
    let q = raw_query.trim().to_ascii_lowercase();
    let trimmed = raw_query.trim();
    if q.is_empty() {
        return Vec::new();
    }
    let matches_settings = trimmed.contains("设置")
        || trimmed.contains("配置")
        || q == "set"
        || q.starts_with("setting")
        || q.starts_with("config")
        || q.starts_with("pref");
    if !matches_settings {
        return Vec::new();
    }

    let mut out = Vec::new();
    let only_dir = trimmed == "配置目录";
    if !only_dir {
        out.push(QueryHit {
            module_id: "shell.settings".into(),
            id: "shell.open_settings".into(),
            icon: "settings".into(),
            icon_image: None,
            title: "打开设置".into(),
            meta: Some("外观、快捷键、识字翻译与同步".into()),
            inline_answer: None,
            score: 520,
            signal: RowSignal::None,
            primary_action: nookim_sdk::Action {
                id: "open_settings".into(),
                label: "打开".into(),
                icon: "settings".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: Vec::new(),
        });
    }
    out.push(QueryHit {
        module_id: "shell.settings".into(),
        id: "shell.open_config_dir".into(),
        icon: "folder".into(),
        icon_image: None,
        title: "打开配置目录".into(),
        meta: Some(config_dir.to_string_lossy().to_string()),
        inline_answer: None,
        score: if only_dir { 540 } else { 500 },
        signal: RowSignal::None,
        primary_action: nookim_sdk::Action {
            id: "open_config_dir".into(),
            label: "打开".into(),
            icon: "folder".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: Vec::new(),
    });
    out
}

#[derive(Debug, Clone)]
enum PopoverActionKind {
    ModuleAction { module_id: String, action_id: String },
    CopyTitle,
    ClipAutoPaste,
    ClipCopyOnly,
    ClipTogglePin,
    ClipJsonPretty,
    ClipJsonCompact,
    ClipTimestampCopy,
    ClipColorConvert,
    ClipOpenUrl,
    ClipPinImage,
    ClipRevealImage,
    ClipDelete,
    ClipClearUnpinned,
    LexiconNewQuestion,
    LexiconOpenLibrary,
    LexiconTogglePin,
    LexiconOpenSettings,
    OpenClipboard,
    ToggleSettings,
    ToggleBlur,
    ToggleTheme,
}

#[derive(Debug, Clone)]
struct PopoverAction {
    kind: PopoverActionKind,
    icon_path: &'static str,
    label: String,
    hint: &'static str,
}

const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);

#[derive(Debug, Clone)]
struct CaretBlinkState {
    visible: bool,
    last_flip: Instant,
}

impl CaretBlinkState {
    fn new(now: Instant) -> Self {
        Self {
            visible: true,
            last_flip: now,
        }
    }

    fn reset(&mut self, now: Instant) -> bool {
        let changed = !self.visible;
        self.visible = true;
        self.last_flip = now;
        changed
    }

    fn tick(&mut self, now: Instant, active: bool) -> bool {
        if !active {
            return self.reset(now);
        }
        if now.saturating_duration_since(self.last_flip) >= CARET_BLINK_INTERVAL {
            self.visible = !self.visible;
            self.last_flip = now;
            return true;
        }
        false
    }
}

pub struct NookimWindow {
    pub(crate) runtime: Arc<ShellRuntime>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) theme: NookimTheme,
    pub(crate) theme_registry: ThemeRegistry,
    pub(crate) appearance_mode: AppearanceMode,
    pub(crate) dark_theme_id: String,
    pub(crate) light_theme_id: String,
    pub(crate) active_theme_id: String,
    pub(crate) system_is_dark: bool,
    pub(crate) advanced_ui: AdvancedUiConfig,
    active_icon_pack: Arc<RwLock<Option<String>>>,
    last_config_fingerprint: u64,
    last_config_poll: Instant,
    last_hwnd_width: f32,
    pub(crate) active_view: ActiveView,
    pub(crate) launcher_scope: LauncherScope,
    pub(crate) proc_filter_tab: ProcFilterTab,
    pub(crate) launcher_scroll_handle: ScrollHandle,
    pub(crate) pending_confirm: Option<PendingConfirmAction>,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) lexicon_sub_tab: LexiconSubTab,
    pub(crate) settings_tab_epoch: u64,
    pub(crate) settings_inline_draft: Option<SettingsInlineDraft>,
    pub(crate) settings_draft_marked_range: Option<Range<usize>>,
    pub(crate) settings_draft_reveal_secret: bool,
    pub(crate) active_lexicon_field: Option<LexiconDirectField>,
    pub(crate) lexicon_api_key_input: String,
    pub(crate) lexicon_base_url_input: String,
    pub(crate) lexicon_add_model_input: String,
    pub(crate) lexicon_models_fetching: bool,
    pub(crate) lexicon_models_fetch_note: Option<String>,
    pub(crate) lexicon_input_select_all: bool,
    pub(crate) cached_lexicon_key_source: Option<GeminiKeySource>,
    pub(crate) lexicon_key_loaded: bool,
    pub(crate) recording_action_id: Option<String>,
    manually_expanded: bool,
    pub(crate) empty_subview_return_presses: u8,
    pub(crate) query: String,
    pub(crate) query_select_all: bool,
    pub(crate) marked_range: Option<Range<usize>>,
    input_bounds: Bounds<Pixels>,
    pub(crate) hits: Vec<QueryHit>,
    pub(crate) clipboard_records: Vec<ClipboardRecord>,
    pub(crate) clipboard_selected: usize,
    pub(crate) scratchpad_error: Option<String>,
    pub(crate) snippet_items: Vec<SnippetItem>,
    pub(crate) snippet_selected: usize,
    pub(crate) snippet_draft: Option<SnippetEditorDraft>,
    stash_edge: Option<Entity<StashEdgeWindow>>,
    pub(crate) lexicon_state: LexiconViewState,
    pub(crate) lexicon_preset_draft: Option<LexiconPresetDraft>,
    pub(crate) ocr_state: OcrTranslateViewState,
    pub(crate) modules: Vec<ModuleSnapshot>,
    pub(crate) selected: usize,
    action_menu_open: bool,
    action_menu_index: usize,
    pub(crate) blur_to_hide: bool,
    pub(crate) autostart_enabled: bool,
    is_visible: bool,
    is_hiding: bool,
    show_epoch: u64,
    hide_epoch: u64,
    popover_epoch: u64,
    confirm_epoch: u64,
    pub(crate) stage_epoch: u64,
    shrink_generation: u64,
    last_catalog_version: u64,
    last_clipboard_version: u64,
    last_lexicon_version: u64,
    last_keymap_version: u64,
    last_hwnd_height: f32,
    last_shown_at: Instant,
    ambient_clock: String,
    ambient_temp: Arc<Mutex<Option<String>>>,
    last_clock_tick: Instant,
    last_ax_prompt_at: Option<Instant>,
    pub(crate) raw_window_id: Option<isize>,
    previous_frontmost: Option<FrontmostWindowSnapshot>,
    pub(crate) status_hint: Option<String>,
    status_hint_expires_at: Option<Instant>,
    pub(crate) toast: ToastState,
    caret_blink: CaretBlinkState,
    _activation_sub: Option<Subscription>,
    _appearance_sub: Option<Subscription>,
}

impl NookimWindow {
    pub fn new(
        runtime: Arc<ShellRuntime>,
        active_icon_pack: Arc<RwLock<Option<String>>>,
        focus_handle: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let raw_window_id = extract_raw_window_id(window);
        if let Some(id) = raw_window_id {
            configure_floating_window(id);
            show_and_focus_native_window(id, true);
        }

        let system_is_dark = is_dark_appearance(window.appearance());
        let theme_registry = ThemeRegistry::load(&runtime.config_dir);
        let (appearance_mode, dark_theme_id, light_theme_id, cfg_icon_pack, advanced_ui, blur_to_hide) =
            runtime
                .config
                .lock()
                .map(|cfg| {
                    (
                        AppearanceMode::parse(&cfg.shared.appearance_mode),
                        cfg.shared.dark_theme.clone(),
                        cfg.shared.light_theme.clone(),
                        cfg.shared.icon_pack.clone(),
                        cfg.shared.advanced.clamped(),
                        cfg.shared.blur_to_hide,
                    )
                })
                .unwrap_or_else(|_| {
                    (
                        AppearanceMode::System,
                        "smoked_titanium".into(),
                        "anodized_silver".into(),
                        None,
                        AdvancedUiConfig::default(),
                        true,
                    )
                });

        let resolved_entry = theme_registry.resolve(
            appearance_mode,
            system_is_dark,
            &dark_theme_id,
            &light_theme_id,
        );
        let theme = resolved_entry.palette;
        let active_theme_id = resolved_entry.id.clone();
        let effective_pack = cfg_icon_pack.or_else(|| resolved_entry.icon_pack.clone());
        if let Ok(mut pack_slot) = active_icon_pack.write() {
            *pack_slot = effective_pack;
        }
        let initial_fingerprint = config_dir_fingerprint(&runtime.config_dir);

        let initial_hint = runtime.daemon.hotkey_status().conflict_note;
        let autostart_enabled = is_autostart_enabled();
        let initial_lexicon_base_url = runtime
            .config
            .lock()
            .map(|cfg| cfg.shared.lexicon_base_url.clone())
            .unwrap_or_default();

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.reset_caret_blink();
            }
            let keep_lexicon_open = this.active_view == ActiveView::Lexicon
                && (this.lexicon_state.pin_stay_open || this.lexicon_state.file_dialog_open);
            let keep_settings_editing = this.active_view == ActiveView::Settings
                && (this.settings_inline_draft.is_some()
                    || this.lexicon_preset_draft.is_some()
                    || this.active_lexicon_field.is_some());
            if this.blur_to_hide
                && !keep_lexicon_open
                && !keep_settings_editing
                && this.is_visible
                && !this.is_hiding
                && this.recording_action_id.is_none()
                && !window.is_window_active()
                && this.last_shown_at.elapsed() > Duration::from_millis(240)
            {
                this.hide_window(false, window, cx);
            }
        });

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            let next_dark = is_dark_appearance(window.appearance());
            if this.system_is_dark != next_dark {
                this.system_is_dark = next_dark;
                if this.appearance_mode == AppearanceMode::System {
                    this.apply_resolved_theme(cx);
                    cx.notify();
                }
            }
        });

        let initial_catalog_version = runtime.launcher.catalog_version();
        let initial_clipboard_version = runtime.clipboard.version();
        let initial_lexicon_version = runtime.lexicon.version();
        let initial_keymap_version = runtime.keymap.version();

        let ambient_temp: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let temp_slot = ambient_temp.clone();
            let _ = std::thread::Builder::new()
                .name("nookim-ambient-weather".into())
                .spawn(move || {
                    loop {
                        if let Some(temp) = fetch_local_temp_short()
                            && let Ok(mut guard) = temp_slot.lock()
                        {
                            *guard = Some(temp);
                        }
                        std::thread::sleep(Duration::from_secs(1800));
                    }
                });
        }

        let initial_frontmost = runtime.platform.snapshot_frontmost_window();

        let initial_width = advanced_ui.window_width_px as f32;
        let mut this = Self {
            runtime,
            focus_handle,
            theme,
            theme_registry,
            appearance_mode,
            dark_theme_id,
            light_theme_id,
            active_theme_id,
            system_is_dark,
            advanced_ui,
            active_icon_pack,
            last_config_fingerprint: initial_fingerprint,
            last_config_poll: Instant::now(),
            last_hwnd_width: initial_width,
            active_view: ActiveView::Launcher,
            launcher_scope: LauncherScope::All,
            proc_filter_tab: ProcFilterTab::Listening,
            launcher_scroll_handle: ScrollHandle::new(),
            pending_confirm: None,
            settings_tab: SettingsTab::General,
            lexicon_sub_tab: LexiconSubTab::Service,
            settings_tab_epoch: 1,
            settings_inline_draft: None,
            settings_draft_marked_range: None,
            settings_draft_reveal_secret: false,
            active_lexicon_field: None,
            lexicon_api_key_input: String::new(),
            lexicon_base_url_input: initial_lexicon_base_url,
            lexicon_add_model_input: String::new(),
            lexicon_models_fetching: false,
            lexicon_models_fetch_note: None,
            lexicon_input_select_all: false,
            cached_lexicon_key_source: None,
            lexicon_key_loaded: false,
            recording_action_id: None,
            manually_expanded: false,
            empty_subview_return_presses: 0,
            query: String::new(),
            query_select_all: false,
            marked_range: None,
            input_bounds: Bounds::default(),
            hits: Vec::new(),
            clipboard_records: Vec::new(),
            clipboard_selected: 0,
            scratchpad_error: None,
            snippet_items: Vec::new(),
            snippet_selected: 0,
            snippet_draft: None,
            stash_edge: None,
            lexicon_state: LexiconViewState::default(),
            lexicon_preset_draft: None,
            ocr_state: OcrTranslateViewState::default(),
            modules: Vec::new(),
            selected: 0,
            action_menu_open: false,
            action_menu_index: 0,
            blur_to_hide,
            autostart_enabled,
            is_visible: true,
            is_hiding: false,
            show_epoch: 1,
            hide_epoch: 0,
            popover_epoch: 0,
            confirm_epoch: 0,
            stage_epoch: 1,
            shrink_generation: 0,
            last_catalog_version: initial_catalog_version,
            last_clipboard_version: initial_clipboard_version,
            last_lexicon_version: initial_lexicon_version,
            last_keymap_version: initial_keymap_version,
            last_hwnd_height: COLLAPSED_HEIGHT + HWND_MOTION_MARGIN,
            last_shown_at: Instant::now(),
            ambient_clock: local_clock_label(),
            ambient_temp,
            last_clock_tick: Instant::now(),
            last_ax_prompt_at: None,
            raw_window_id,
            previous_frontmost: Some(initial_frontmost),
            status_hint: initial_hint,
            status_hint_expires_at: None,
            toast: ToastState::new(),
            caret_blink: CaretBlinkState::new(Instant::now()),
            _activation_sub: Some(activation_sub),
            _appearance_sub: Some(appearance_sub),
        };
        this.refresh();
        this.sync_window_height(window, cx);

        let edge_stash = this.runtime.stash.clone();
        let edge_theme = this.theme;
        let edge_enabled = this.is_module_active("builtin.stash");
        let main_weak = cx.entity().downgrade();
        cx.defer(move |cx| {
            open_stash_edge_window(edge_stash, edge_theme, edge_enabled, cx, move |edge_entity, cx| {
                let _ = main_weak.update(cx, |this, _| {
                    this.stash_edge = Some(edge_entity);
                });
            });
        });

        cx.spawn_in(window, async move |weak_view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                let keep_going = weak_view.update_in(cx, |this, window, cx| {
                    while let Some(event) = this.runtime.daemon.try_recv() {
                        this.handle_platform_event(event, window, cx);
                    }
                    let img_reqs = drain_shell_image_requests();
                    if let Some(req) = img_reqs.into_iter().last() {
                        let was_hidden = !this.is_visible;
                        this.switch_view(ActiveView::OcrTranslate, window, cx);
                        this.show_window(was_hidden, window, cx);
                        this.run_ocr_on_png(req.png_bytes, req.auto_translate, cx);
                    }
                    let ver = this.runtime.launcher.catalog_version();
                    if ver != this.last_catalog_version {
                        this.last_catalog_version = ver;
                        if this.active_view == ActiveView::Launcher
                            && this.launcher_scope == LauncherScope::All
                        {
                            this.refresh();
                            this.sync_window_height(window, cx);
                            cx.notify();
                        }
                    }
                    let clip_ver = this.runtime.clipboard.version();
                    if clip_ver != this.last_clipboard_version {
                        this.last_clipboard_version = clip_ver;
                        if this.active_view == ActiveView::Clipboard || this.is_home_mode() {
                            this.refresh();
                            this.sync_window_height(window, cx);
                            cx.notify();
                        }
                    }
                    let lex_ver = this.runtime.lexicon.version();
                    if lex_ver != this.last_lexicon_version {
                        this.last_lexicon_version = lex_ver;
                        if this.active_view == ActiveView::Lexicon
                            || (this.active_view == ActiveView::Launcher
                                && this.launcher_scope == LauncherScope::All)
                        {
                            this.refresh();
                            this.sync_window_height(window, cx);
                            cx.notify();
                        }
                    }
                    let km_ver = this.runtime.keymap.version();
                    if km_ver != this.last_keymap_version {
                        this.last_keymap_version = km_ver;
                        if let Ok(hotkeys) = this.runtime.hotkeys.lock() {
                            this.sync_tray_indicator(&hotkeys);
                        }
                        cx.notify();
                    }
                    if let Some(edge) = this.stash_edge.clone() {
                        edge.update(cx, |view, cx| {
                            view.sync_from_storage(cx);
                        });
                    }
                    if this.toast.tick(Instant::now()) {
                        cx.notify();
                    }
                    if let Some(pending) = &this.pending_confirm
                        && Instant::now().saturating_duration_since(pending.armed_at)
                            >= CONFIRM_PROMPT_TTL
                    {
                        this.pending_confirm = None;
                        this.sync_window_height(window, cx);
                        cx.notify();
                    }
                    let blink_active = this.is_visible
                        && !this.is_hiding
                        && this.active_view == ActiveView::Lexicon
                        && window.is_window_active()
                        && !cx.reduce_motion();
                    if this.caret_blink.tick(Instant::now(), blink_active) {
                        cx.notify();
                    }
                    if let Some(expires_at) = this.status_hint_expires_at
                        && Instant::now() >= expires_at
                    {
                        this.status_hint_expires_at = None;
                        this.status_hint = None;
                        cx.notify();
                    }
                    if this.last_clock_tick.elapsed() >= Duration::from_secs(10) {
                        this.last_clock_tick = Instant::now();
                        let next_clock = local_clock_label();
                        if next_clock != this.ambient_clock {
                            this.ambient_clock = next_clock;
                            cx.notify();
                        }
                    }
                    if this.last_config_poll.elapsed() >= Duration::from_millis(900) {
                        this.last_config_poll = Instant::now();
                        let fp = config_dir_fingerprint(&this.runtime.config_dir);
                        if fp != this.last_config_fingerprint {
                            this.last_config_fingerprint = fp;
                            this.reload_config_and_themes(false, window, cx);
                        }
                    }
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        this
    }

    fn is_home_mode(&self) -> bool {
        self.active_view == ActiveView::Launcher
            && self.launcher_scope == LauncherScope::All
            && self.query.is_empty()
            && !self.action_menu_open
    }

    fn is_expanded(&self) -> bool {
        let _ = self.manually_expanded;
        true
    }

    fn show_footer(&self) -> bool {
        !self.is_home_mode()
            && !matches!(self.active_view, ActiveView::Lexicon | ActiveView::OcrTranslate)
    }

    fn launcher_results_height(&self) -> f32 {
        if self.launcher_scope == LauncherScope::Translate {
            return COLLAPSED_HEIGHT + TRANSLATE_SCOPE_HEIGHT + FOOTER_HEIGHT;
        }
        let tab_bar_h = if self.launcher_scope == LauncherScope::Ports {
            PROC_TAB_BAR_HEIGHT
        } else {
            0.0
        };
        if self.hits.is_empty() {
            return COLLAPSED_HEIGHT + tab_bar_h + 58.0 + FOOTER_HEIGHT;
        }
        let has_calc_hero = self
            .hits
            .first()
            .is_some_and(|h| h.module_id == "builtin.calculator");
        let start_idx = usize::from(has_calc_hero);
        let grouped = self.launcher_scope == LauncherScope::All
            && !is_explicit_prefix_query(&self.query);
        let mut group_headers = 0usize;
        if grouped {
            let mut last_group = None;
            for hit in self.hits.iter().skip(start_idx) {
                let g = hit_group_kind(hit);
                if last_group != Some(g) {
                    group_headers += 1;
                    last_group = Some(g);
                }
            }
        }
        let normal_rows = self.hits.len().saturating_sub(start_idx) as f32;
        let hero_h = if has_calc_hero {
            CALC_HERO_HEIGHT + 6.0
        } else {
            0.0
        };
        let total = COLLAPSED_HEIGHT
            + tab_bar_h
            + STAGE_PADDING_Y
            + hero_h
            + group_headers as f32 * GROUP_HEADER_HEIGHT
            + normal_rows * ROW_STEP_HEIGHT
            + FOOTER_HEIGHT;
        total.min(540.0)
    }

    fn desired_window_height(&self) -> f32 {
        match self.active_view {
            ActiveView::Settings => SETTINGS_HEIGHT,
            ActiveView::Clipboard => CLIPBOARD_HEIGHT,
            ActiveView::Scratchpad => SCRATCHPAD_HEIGHT,
            ActiveView::Snippets => SNIPPETS_HEIGHT,
            ActiveView::Lexicon => LEXICON_HEIGHT,
            ActiveView::OcrTranslate => OCR_TRANSLATE_HEIGHT,
            ActiveView::PeerLink => PEER_LINK_HEIGHT,
            ActiveView::Launcher => {
                if self.is_home_mode() {
                    let fresh_h = if self.is_module_active("builtin.clipboard")
                        && self.runtime.clipboard.fresh_record().is_some()
                    {
                        HOME_FRESH_CLIP_HEIGHT
                    } else {
                        0.0
                    };
                    return COLLAPSED_HEIGHT + fresh_h + HOME_TOOL_BAR_HEIGHT;
                }
                let base = if self.launcher_scope == LauncherScope::Ports {
                    PROC_SCOPE_HEIGHT
                } else {
                    self.launcher_results_height()
                };
                if self.action_menu_open {
                    let action_count = self.current_popover_actions().len().max(1) as f32;
                    let popover_needed = 42.0 + 10.0 + action_count * 34.0 + 12.0;
                    base.max(popover_needed).min(560.0)
                } else if self.pending_confirm.is_some() {
                    base.max(204.0)
                } else {
                    base
                }
            }
        }
    }

    fn window_width(&self) -> f32 {
        self.advanced_ui.window_width_px as f32
    }

    pub(crate) fn sync_window_height(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_w = self.window_width();
        let target_hwnd = self.desired_window_height() + HWND_MOTION_MARGIN;
        if cfg!(target_os = "macos") {
            if (target_hwnd - self.last_hwnd_height).abs() > 0.5
                || (target_w - self.last_hwnd_width).abs() > 0.5
            {
                self.shrink_generation = self.shrink_generation.wrapping_add(1);
                self.last_hwnd_height = target_hwnd;
                self.last_hwnd_width = target_w;
                if let Some(id) = self.raw_window_id {
                    resize_floating_window(id, target_w, target_hwnd);
                } else {
                    window.resize(size(px(target_w), px(target_hwnd)));
                }
                cx.spawn_in(window, async move |weak_view, cx| {
                    let _ = weak_view.update_in(cx, |_, window, cx| {
                        window.refresh();
                        cx.notify();
                    });
                })
                .detach();
            }
            return;
        }

        if target_hwnd > self.last_hwnd_height + 0.5
            || (target_w - self.last_hwnd_width).abs() > 0.5
        {
            self.shrink_generation = self.shrink_generation.wrapping_add(1);
            self.last_hwnd_height = target_hwnd;
            self.last_hwnd_width = target_w;
            window.resize(size(px(target_w), px(target_hwnd)));
        } else if target_hwnd < self.last_hwnd_height - 0.5 {
            self.shrink_generation = self.shrink_generation.wrapping_add(1);
            let shrink_gen = self.shrink_generation;
            cx.spawn_in(window, async move |weak_view, cx| {
                cx.background_executor()
                    .timer(NookimMotion::COLLAPSE_SETTLE_DELAY)
                    .await;
                let _ = weak_view.update_in(cx, |this, window, _| {
                    if this.shrink_generation == shrink_gen {
                        let settled = this.desired_window_height() + HWND_MOTION_MARGIN;
                        let w = this.window_width();
                        if (settled - this.last_hwnd_height).abs() > 0.5
                            || (w - this.last_hwnd_width).abs() > 0.5
                        {
                            this.last_hwnd_height = settled;
                            this.last_hwnd_width = w;
                            window.resize(size(px(w), px(settled)));
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn set_launcher_scope(
        &mut self,
        next: LauncherScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.active_view = ActiveView::Launcher;
        self.launcher_scope = next;
        if next == LauncherScope::Ports {
            self.proc_filter_tab = ProcFilterTab::Listening;
        }
        self.query.clear();
        self.query_select_all = false;
        self.marked_range = None;
        self.selected = 0;
        self.pending_confirm = None;
        self.status_hint = None;
        self.status_hint_expires_at = None;
        window.notify_text_input_changed(&self.focus_handle);
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    pub(crate) fn set_proc_filter_tab(
        &mut self,
        tab: ProcFilterTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.proc_filter_tab == tab {
            return;
        }
        self.proc_filter_tab = tab;
        self.selected = 0;
        self.pending_confirm = None;
        self.refresh();
        self.launcher_scroll_handle.scroll_to_item(0);
        self.sync_window_height(window, cx);
        cx.notify();
    }

    pub(crate) fn send_text_to_scratchpad(
        &mut self,
        text: String,
        format_as_json: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = self.runtime.scratchpad.state();
        let target_idx = if let Some(idx) = state.tabs.iter().position(|t| t.content.trim().is_empty())
        {
            idx
        } else if state.tabs.len() < MAX_TABS
            && let Some(_tab) = self.runtime.scratchpad.add_tab()
        {
            self.runtime.scratchpad.state().tabs.len().saturating_sub(1)
        } else {
            state.active_index
        };
        let (final_text, err) = if format_as_json {
            match apply_action(ContextAction::JsonFormat, &text) {
                Ok(formatted) => (formatted, None),
                Err(e) => (text, Some(e)),
            }
        } else {
            (text, None)
        };
        self.runtime.scratchpad.set_active_index(target_idx);
        self.runtime
            .scratchpad
            .update_content(target_idx, final_text);
        self.scratchpad_error = err.clone();
        self.status_hint = Some(match err {
            Some(e) => e,
            None if format_as_json => "已格式化 JSON 并送入草稿纸".into(),
            None => "已送入草稿纸".into(),
        });
        self.switch_view(ActiveView::Scratchpad, window, cx);
    }

    pub(crate) fn caret_visible(&self) -> bool {
        self.caret_blink.visible
    }

    pub(crate) fn reset_caret_blink(&mut self) {
        self.caret_blink.reset(Instant::now());
    }

    pub(crate) fn switch_view(
        &mut self,
        next: ActiveView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_view != next {
            self.reset_caret_blink();
            if self.active_view == ActiveView::Lexicon {
                self.lexicon_state.pin_stay_open = false;
                self.lexicon_state.modal = None;
                self.lexicon_close_refs(false, window);
            }
            self.active_view = next;
            if next == ActiveView::Launcher {
                self.launcher_scope = LauncherScope::All;
            }
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
            self.recording_action_id = None;
            self.clear_settings_draft();
            self.empty_subview_return_presses = 0;
            self.query.clear();
            self.query_select_all = false;
            self.marked_range = None;
            window.notify_text_input_changed(&self.focus_handle);
            self.refresh();
            if next == ActiveView::Lexicon {
                self.enter_lexicon_view(window, cx);
            } else if next == ActiveView::Settings && self.settings_tab == SettingsTab::Lexicon {
                self.ensure_lexicon_key_loaded();
            }
            self.sync_window_height(window, cx);
            cx.notify();
        }
    }

    fn handle_platform_event(
        &mut self,
        event: PlatformEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PlatformEvent::ToggleLauncher { frontmost } => {
                if self.is_visible && !self.is_hiding && window.is_window_active() {
                    self.hide_window(true, window, cx);
                } else {
                    let was_hidden = !self.is_visible;
                    self.previous_frontmost = Some(frontmost);
                    self.active_view = ActiveView::Launcher;
                    self.launcher_scope = LauncherScope::All;
                    self.recording_action_id = None;
                    self.action_menu_open = false;
                    self.manually_expanded = false;
                    self.empty_subview_return_presses = 0;
                    self.status_hint = self.runtime.daemon.hotkey_status().conflict_note;
                    self.query.clear();
                    self.query_select_all = false;
                    self.marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.show_window(was_hidden, window, cx);
                }
            }
            PlatformEvent::ToggleClipboard { frontmost } => {
                if !self.is_module_active("builtin.clipboard") {
                    return;
                }
                if self.is_visible
                    && !self.is_hiding
                    && window.is_window_active()
                    && self.active_view == ActiveView::Clipboard
                {
                    self.hide_window(true, window, cx);
                } else {
                    let was_hidden = !self.is_visible;
                    self.previous_frontmost = Some(frontmost);
                    self.active_view = ActiveView::Clipboard;
                    self.launcher_scope = LauncherScope::All;
                    self.stage_epoch = self.stage_epoch.wrapping_add(1);
                    self.recording_action_id = None;
                    self.action_menu_open = false;
                    self.manually_expanded = false;
                    self.empty_subview_return_presses = 0;
                    self.status_hint = self.runtime.daemon.hotkey_status().conflict_note;
                    self.query.clear();
                    self.query_select_all = false;
                    self.marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.show_window(was_hidden, window, cx);
                }
            }
            PlatformEvent::OpenSettings => {
                let was_hidden = !self.is_visible;
                self.active_view = ActiveView::Settings;
                if self.settings_tab == SettingsTab::Lexicon {
                    self.ensure_lexicon_key_loaded();
                }
                self.stage_epoch = self.stage_epoch.wrapping_add(1);
                self.action_menu_open = false;
                self.empty_subview_return_presses = 0;
                self.show_window(was_hidden, window, cx);
            }
            PlatformEvent::StartScreenshot => {
                if !self.is_module_active("builtin.screenshot") {
                    return;
                }
                self.trigger_screenshot_capture(window, cx);
            }
            PlatformEvent::ToggleTheme => {
                self.toggle_theme(cx);
            }
            PlatformEvent::ToggleKeymapPause => {
                self.toggle_keymap_pause(cx);
            }
            PlatformEvent::EmergencyStopKeymap => {
                self.emergency_stop_keymap(cx);
            }
            PlatformEvent::Quit => {
                self.runtime.keymap.stop();
                self.runtime.daemon.shutdown();
                cx.quit();
            }
            PlatformEvent::ActionHotkey {
                action_id,
                frontmost,
            } => {
                if action_id.starts_with("window.") && !self.is_module_active("builtin.window_mgr") {
                    return;
                }
                if let Some(snap_act) = WindowSnapAction::from_action_id(&action_id) {
                    let gap_px = self
                        .runtime
                        .config
                        .lock()
                        .map(|c| c.shared.window_gap_px)
                        .unwrap_or(0);
                    if let Err(err) = self
                        .runtime
                        .window_mgr
                        .execute_snap(snap_act, &frontmost, gap_px)
                    {
                        let ax_denied = matches!(
                            self.runtime
                                .platform
                                .inspect_permissions()
                                .state_of(nookim_sdk::PermissionKind::Accessibility),
                            nookim_sdk::PermissionState::Denied
                                | nookim_sdk::PermissionState::StaleSignature
                        );
                        if ax_denied {
                            let now = Instant::now();
                            let should_prompt = self
                                .last_ax_prompt_at
                                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(15));
                            if should_prompt {
                                self.last_ax_prompt_at = Some(now);
                                let _ = self
                                    .runtime
                                    .platform
                                    .open_permission_settings(nookim_sdk::PermissionKind::Accessibility);
                            }
                        }
                        self.status_hint = Some(err);
                        if self.is_visible {
                            self.toast_warn(if ax_denied {
                                "需开启辅助功能权限"
                            } else {
                                "窗口分屏未生效"
                            });
                        }
                        cx.notify();
                    }
                }
            }
        }
    }

    fn show_window(&mut self, recenter: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_epoch = self.hide_epoch.wrapping_add(1);
        self.is_hiding = false;
        self.is_visible = true;
        self.show_epoch = self.show_epoch.wrapping_add(1);
        self.last_shown_at = Instant::now();
        self.reset_caret_blink();
        self.refresh();
        let target_w = self.window_width();
        let target_hwnd = self.desired_window_height() + HWND_MOTION_MARGIN;
        self.shrink_generation = self.shrink_generation.wrapping_add(1);
        if (target_hwnd - self.last_hwnd_height).abs() > 0.5
            || (target_w - self.last_hwnd_width).abs() > 0.5
        {
            self.last_hwnd_height = target_hwnd;
            self.last_hwnd_width = target_w;
            if cfg!(target_os = "macos")
                && let Some(id) = self.raw_window_id
            {
                resize_floating_window(id, target_w, target_hwnd);
            } else {
                window.resize(size(px(target_w), px(target_hwnd)));
            }
        }
        if let Some(id) = self.raw_window_id {
            show_and_focus_native_window(id, recenter);
        }
        window.activate_window();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub(crate) fn hide_window(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_visible || self.is_hiding {
            return;
        }
        self.action_menu_open = false;
        self.recording_action_id = None;
        let restore_target = if restore_focus {
            self.previous_frontmost
                .as_ref()
                .and_then(|f| f.window_id.or(f.pid.map(u64::from)))
        } else {
            None
        };

        if cfg!(target_os = "macos") {
            self.hide_epoch = self.hide_epoch.wrapping_add(1);
            self.is_hiding = false;
            self.is_visible = false;
            self.manually_expanded = false;
            self.launcher_scope = LauncherScope::All;
            if !self.query.is_empty() {
                self.query.clear();
                self.query_select_all = false;
                self.marked_range = None;
                window.notify_text_input_changed(&self.focus_handle);
            }
            if let Some(id) = self.raw_window_id {
                hide_native_window(id, restore_target);
            }
            cx.notify();
            return;
        }

        self.is_hiding = true;
        self.hide_epoch = self.hide_epoch.wrapping_add(1);
        let current_hide_epoch = self.hide_epoch;
        cx.notify();

        cx.spawn_in(window, async move |weak_view, cx| {
            cx.background_executor()
                .timer(NookimMotion::FAST + Duration::from_millis(10))
                .await;
            let _ = weak_view.update_in(cx, |this, _, cx| {
                if this.is_hiding && this.hide_epoch == current_hide_epoch {
                    this.is_hiding = false;
                    this.is_visible = false;
                    if let Some(id) = this.raw_window_id {
                        hide_native_window(id, restore_target);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn trigger_screenshot_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let should_hide = self.is_visible && self.blur_to_hide;
        if should_hide {
            self.hide_epoch = self.hide_epoch.wrapping_add(1);
            self.is_hiding = false;
            self.is_visible = false;
            self.action_menu_open = false;
            self.recording_action_id = None;
            if let Some(id) = self.raw_window_id {
                hide_native_window(id, None);
            }
            cx.notify();
        }

        let delay_ms = if should_hide { 55 } else { 0 };
        cx.spawn_in(window, async move |weak_view, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            let captured = cx
                .background_executor()
                .spawn(async { capture_active_monitor() })
                .await;

            match captured {
                Ok(screen) => {
                    let _ = cx.update(|_window, app| {
                        let _ = open_capture_overlay(screen, app);
                    });
                }
                Err(err) => {
                    let _ = weak_view.update_in(cx, |this, _, cx| {
                        this.status_hint = Some(format!("截屏失败: {err}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn perform_auto_paste(&mut self, text: String, cx: &mut Context<Self>) {
        self.runtime.clipboard.mark_self_copied(&text);
        self.is_hiding = false;
        self.is_visible = false;
        self.action_menu_open = false;
        self.query.clear();
        self.query_select_all = false;
        self.empty_subview_return_presses = 0;

        let target_front = self.previous_frontmost.clone();
        if let Some(id) = self.raw_window_id {
            hide_native_window(id, target_front.as_ref().and_then(|f| f.window_id));
        }

        let platform = self.runtime.platform.clone();
        std::thread::spawn(move || {
            let _ = platform.auto_paste_text(&text, target_front.as_ref());
        });
        cx.notify();
    }

    pub(crate) fn perform_auto_paste_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.runtime.clipboard.mark_self_copied_image(&path);
        self.is_hiding = false;
        self.is_visible = false;
        self.action_menu_open = false;
        self.query.clear();
        self.query_select_all = false;
        self.empty_subview_return_presses = 0;

        let target_front = self.previous_frontmost.clone();
        if let Some(id) = self.raw_window_id {
            hide_native_window(id, target_front.as_ref().and_then(|f| f.window_id));
        }

        std::thread::spawn(move || {
            let _ = nookim_platform::auto_paste_png_file(&path, target_front.as_ref());
        });
        cx.notify();
    }

    pub(crate) fn pin_clipboard_image(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(bytes) = std::fs::read(path) else {
            self.status_hint = Some("读取剪贴板图片文件失败".into());
            cx.notify();
            return;
        };
        let Ok(cropped) = nookim_platform::capture::decode_png_to_cropped(&bytes) else {
            self.status_hint = Some("解码剪贴板图片失败".into());
            cx.notify();
            return;
        };
        let monitors = self.runtime.platform.list_monitors();
        let active_mon = monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first());
        let (scale, phys_x, phys_y) = match active_mon {
            Some(m) => {
                let s = m.scale_factor.max(1.0);
                let mx = (m.work_x as f32 * s).round() as i32;
                let my = (m.work_y as f32 * s).round() as i32;
                let mw = (m.work_width as f32 * s).round() as i32;
                let mh = (m.work_height as f32 * s).round() as i32;
                let px = mx + ((mw - cropped.width as i32) / 2).max(24);
                let py = my + ((mh - cropped.height as i32) / 2).max(48);
                (s, px, py)
            }
            None => (1.0, 240, 180),
        };

        self.hide_window(false, window, cx);
        let _ = crate::pin_window::open_pin_window(cropped, phys_x, phys_y, scale, cx);
    }

    pub(crate) fn auto_paste_selected_clipboard(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() else {
            return;
        };
        if rec.kind == ClipboardKind::Image
            && let Some(path) = rec.image_path
        {
            self.perform_auto_paste_image(path, cx);
        } else {
            self.perform_auto_paste(rec.content, cx);
        }
    }

    pub(crate) fn flash_hint(&mut self, msg: impl Into<String>) {
        self.toast.info(msg);
    }

    pub(crate) fn toast_success(&mut self, msg: impl Into<String>) {
        self.toast.success(msg);
    }

    pub(crate) fn toast_warn(&mut self, msg: impl Into<String>) {
        self.toast.warn(msg);
    }

    pub(crate) fn show_toast(&mut self, kind: ToastKind, msg: impl Into<String>) {
        self.toast.show(kind, msg);
    }

    pub(crate) fn clear_hint(&mut self) {
        self.status_hint = None;
        self.status_hint_expires_at = None;
    }

    pub(crate) fn toggle_clipboard_pin(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.runtime.clipboard.toggle_pin(id).is_some() {
            self.refresh();
            cx.notify();
        }
    }

    pub(crate) fn delete_clipboard_item(&mut self, id: i64, cx: &mut Context<Self>) {
        self.runtime.clipboard.delete(id);
        self.refresh();
        cx.notify();
    }

    pub(crate) fn clear_unpinned_clipboard(&mut self, cx: &mut Context<Self>) {
        self.runtime.clipboard.clear_unpinned();
        self.refresh();
        self.toast_success("已清空未置顶");
        cx.notify();
    }

    pub(crate) fn toggle_clipboard_smart_suggest(&mut self, cx: &mut Context<Self>) {
        let mut next = true;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.clipboard_smart_suggest = !cfg.shared.clipboard_smart_suggest;
            next = cfg.shared.clipboard_smart_suggest;
            let _ = cfg.save_all();
        }
        self.runtime.clipboard.set_smart_suggest_enabled(next);
        self.refresh();
        cx.notify();
    }

    pub(crate) fn add_clipboard_excluded_app(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let proc_name = raw.trim().trim_matches('"');
        if proc_name.is_empty() || proc_name.len() > 80 {
            self.status_hint = Some("请输入有效进程名（如 1Password / KeePassXC.exe）".into());
            cx.notify();
            return false;
        }
        let clean = Path::new(proc_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(proc_name)
            .to_string();
        if let Ok(mut cfg) = self.runtime.config.lock()
            && !cfg
                .shared
                .clipboard_excluded_apps
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&clean))
        {
            cfg.shared.clipboard_excluded_apps.push(clean.clone());
            let _ = cfg.save_all();
            self.runtime
                .clipboard
                .set_excluded_apps(cfg.shared.clipboard_excluded_apps.clone());
        }
        self.clear_hint();
        cx.notify();
        true
    }

    pub(crate) fn remove_clipboard_excluded(&mut self, app_name: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared
                .clipboard_excluded_apps
                .retain(|x| !x.eq_ignore_ascii_case(app_name));
            let _ = cfg.save_all();
            self.runtime
                .clipboard
                .set_excluded_apps(cfg.shared.clipboard_excluded_apps.clone());
        }
        cx.notify();
    }

    fn apply_resolved_theme(&mut self, cx: &mut Context<Self>) {
        let cfg_icon_pack = self
            .runtime
            .config
            .lock()
            .ok()
            .and_then(|c| c.shared.icon_pack.clone());
        let entry = self.theme_registry.resolve(
            self.appearance_mode,
            self.system_is_dark,
            &self.dark_theme_id,
            &self.light_theme_id,
        );
        self.theme = entry.palette;
        self.active_theme_id = entry.id.clone();
        let next_pack = cfg_icon_pack.or_else(|| entry.icon_pack.clone());
        if let Ok(mut slot) = self.active_icon_pack.write() {
            *slot = next_pack;
        }
        if let Some(edge) = self.stash_edge.clone() {
            let palette = self.theme;
            edge.update(cx, |view, cx| {
                view.set_theme(palette, cx);
            });
        }
    }

    pub(crate) fn set_appearance_mode(&mut self, mode: AppearanceMode, cx: &mut Context<Self>) {
        self.appearance_mode = mode;
        self.apply_resolved_theme(cx);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.appearance_mode = mode.as_str().into();
            cfg.shared.theme = self.active_theme_id.clone();
            let _ = cfg.save_all();
        }
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn select_theme_id(&mut self, id: &str, is_dark: bool, cx: &mut Context<Self>) {
        if is_dark {
            self.dark_theme_id = id.to_string();
        } else {
            self.light_theme_id = id.to_string();
        }
        self.apply_resolved_theme(cx);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.dark_theme = self.dark_theme_id.clone();
            cfg.shared.light_theme = self.light_theme_id.clone();
            cfg.shared.theme = self.active_theme_id.clone();
            let _ = cfg.save_all();
        }
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn is_module_active(&self, module_id: &str) -> bool {
        self.modules
            .iter()
            .find(|m| m.manifest.id == module_id)
            .is_some_and(|m| m.state == ModuleState::Active)
    }

    fn is_scope_module_active(&self, scope: LauncherScope) -> bool {
        match scope {
            LauncherScope::All => true,
            LauncherScope::Ssh => self.is_module_active("builtin.ssh"),
            LauncherScope::Ports => self.is_module_active("builtin.proc"),
            LauncherScope::Translate => self.is_module_active("builtin.ocr_translate"),
        }
    }

    pub(crate) fn ensure_lexicon_key_loaded(&mut self) {
        if !self.lexicon_key_loaded {
            self.sync_lexicon_direct_inputs();
        }
    }

    pub(crate) fn sync_lexicon_direct_inputs(&mut self) {
        let (provider, base_url) = self
            .runtime
            .config
            .lock()
            .map(|cfg| {
                (
                    LexiconProvider::parse(&cfg.shared.lexicon_provider),
                    cfg.shared.lexicon_base_url.clone(),
                )
            })
            .unwrap_or_else(|_| (LexiconProvider::Gemini, String::new()));
        match resolve_provider_api_key(provider) {
            Some((key, GeminiKeySource::Keychain)) => {
                self.lexicon_api_key_input = key;
                self.cached_lexicon_key_source = Some(GeminiKeySource::Keychain);
            }
            Some((_, GeminiKeySource::EnvVar)) => {
                self.lexicon_api_key_input.clear();
                self.cached_lexicon_key_source = Some(GeminiKeySource::EnvVar);
            }
            None => {
                self.lexicon_api_key_input.clear();
                self.cached_lexicon_key_source = None;
            }
        }
        self.lexicon_base_url_input = base_url;
        self.lexicon_models_fetch_note = None;
        self.lexicon_input_select_all = false;
        self.settings_draft_reveal_secret = false;
        self.lexicon_state.selected_model.clear();
        self.lexicon_state.selected_model = self.lexicon_active_model();
        self.lexicon_key_loaded = true;
    }

    pub(crate) fn clear_settings_draft(&mut self) {
        self.settings_inline_draft = None;
        self.lexicon_preset_draft = None;
        self.active_lexicon_field = None;
        self.lexicon_input_select_all = false;
        self.settings_draft_marked_range = None;
        self.settings_draft_reveal_secret = false;
    }

    pub(crate) fn is_settings_draft_active(&self) -> bool {
        self.active_view == ActiveView::Settings
            && (self.settings_inline_draft.is_some()
                || self.lexicon_preset_draft.is_some()
                || self.active_lexicon_field.is_some())
    }

    fn active_settings_draft_text(&self) -> Option<&str> {
        if self.active_view != ActiveView::Settings {
            return None;
        }
        if let Some(field) = self.active_lexicon_field {
            return Some(match field {
                LexiconDirectField::ApiKey => self.lexicon_api_key_input.as_str(),
                LexiconDirectField::BaseUrl => self.lexicon_base_url_input.as_str(),
                LexiconDirectField::AddModel => self.lexicon_add_model_input.as_str(),
            });
        }
        if let Some(d) = self.lexicon_preset_draft.as_ref() {
            return Some(d.active_text());
        }
        self.settings_inline_draft.as_ref().map(|d| d.value.as_str())
    }

    fn active_settings_draft_text_mut(&mut self) -> Option<&mut String> {
        if self.active_view != ActiveView::Settings {
            return None;
        }
        if let Some(field) = self.active_lexicon_field {
            return Some(match field {
                LexiconDirectField::ApiKey => &mut self.lexicon_api_key_input,
                LexiconDirectField::BaseUrl => &mut self.lexicon_base_url_input,
                LexiconDirectField::AddModel => &mut self.lexicon_add_model_input,
            });
        }
        if let Some(d) = self.lexicon_preset_draft.as_mut() {
            return Some(d.active_text_mut());
        }
        self.settings_inline_draft.as_mut().map(|d| &mut d.value)
    }

    fn ensure_valid_settings_tab(&mut self) {
        if self
            .settings_tab
            .required_module_id()
            .is_some_and(|mid| !self.is_module_active(mid))
        {
            self.settings_tab = SettingsTab::Advanced;
            self.clear_settings_draft();
        }
    }

    fn sync_stash_edge_visibility(&self, cx: &mut Context<Self>) {
        if let Some(edge) = self.stash_edge.clone() {
            let enabled = self.is_module_active("builtin.stash");
            edge.update(cx, |view, cx| {
                view.set_enabled(enabled, cx);
            });
        }
    }

    fn expand_stash_edge(&self, cx: &mut Context<Self>) {
        if let Some(edge) = self.stash_edge.clone() {
            edge.update(cx, |view, cx| {
                view.set_enabled(true, cx);
                view.set_expanded(true, cx);
            });
        }
    }

    fn sync_module_os_hotkeys(&self, module_id: &str, active: bool) {
        if module_id == "builtin.screenshot" {
            let spec = if active {
                self.runtime
                    .hotkeys
                    .lock()
                    .ok()
                    .and_then(|r| r.get(ACTION_SCREENSHOT_CAPTURE).and_then(|e| e.binding.clone()))
            } else {
                None
            };
            let status = self.runtime.daemon.rebind_screenshot_hotkey(spec.as_ref());
            if active
                && let Some(conflict) = status.conflict_note
                && let Ok(mut hk) = self.runtime.hotkeys.lock()
            {
                hk.mark_external_conflict(ACTION_SCREENSHOT_CAPTURE, conflict);
            }
        } else if module_id == "builtin.clipboard" {
            let spec = if active {
                self.runtime
                    .hotkeys
                    .lock()
                    .ok()
                    .and_then(|r| r.get(ACTION_CLIPBOARD_OPEN).and_then(|e| e.binding.clone()))
            } else {
                None
            };
            let status = self.runtime.daemon.rebind_clipboard_hotkey(spec.as_ref());
            if active
                && let Some(conflict) = status.conflict_note
                && let Ok(mut hk) = self.runtime.hotkeys.lock()
            {
                hk.mark_external_conflict(ACTION_CLIPBOARD_OPEN, conflict);
            }
        } else if module_id == "builtin.window_mgr" {
            let bindings: Vec<(String, Option<HotkeySpec>)> = if let (Ok(actions), Ok(hotkeys)) =
                (self.runtime.actions.lock(), self.runtime.hotkeys.lock())
            {
                actions
                    .list()
                    .into_iter()
                    .filter(|spec| spec.id.starts_with("window.") && spec.allow_global_hotkey)
                    .map(|spec| {
                        let b = if active {
                            hotkeys.get(&spec.id).and_then(|e| e.binding.clone())
                        } else {
                            None
                        };
                        (spec.id.clone(), b)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            for (action_id, binding) in bindings {
                let status = self
                    .runtime
                    .daemon
                    .rebind_action_hotkey(&action_id, binding.as_ref());
                if active
                    && let Some(conflict) = status.conflict_note
                    && let Ok(mut hk) = self.runtime.hotkeys.lock()
                {
                    hk.mark_external_conflict(&action_id, conflict);
                }
            }
        }
    }

    pub(crate) fn reload_config_and_themes(
        &mut self,
        show_hint: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.theme_registry = ThemeRegistry::load(&self.runtime.config_dir);
        let reloaded_disabled = if let Ok(mut cfg) = self.runtime.config.lock() {
            match cfg.reload_from_disk() {
                Ok(()) => {
                    self.appearance_mode = AppearanceMode::parse(&cfg.shared.appearance_mode);
                    self.dark_theme_id = cfg.shared.dark_theme.clone();
                    self.light_theme_id = cfg.shared.light_theme.clone();
                    self.blur_to_hide = cfg.shared.blur_to_hide;
                    self.advanced_ui = cfg.shared.advanced.clamped();
                    self.runtime
                        .clipboard
                        .set_smart_suggest_enabled(cfg.shared.clipboard_smart_suggest);
                    self.runtime
                        .clipboard
                        .set_excluded_apps(cfg.shared.clipboard_excluded_apps.clone());
                    self.runtime
                        .ssh
                        .set_preferred_terminal(cfg.platform.ssh_terminal_app.clone());
                    Some(cfg.platform.disabled_modules.clone())
                }
                Err(err) => {
                    if show_hint {
                        self.status_hint = Some(format!("配置格式有误：{err}"));
                    }
                    None
                }
            }
        } else {
            None
        };

        self.apply_resolved_theme(cx);
        if let Some(disabled_list) = reloaded_disabled {
            let mut changed_modules: Vec<(&'static str, bool)> = Vec::new();
            if let Ok(mut sup) = self.runtime.supervisor.lock() {
                let snaps = sup.snapshots();
                for snap in snaps {
                    if snap.manifest.core_locked || snap.state == ModuleState::UnsupportedOs {
                        continue;
                    }
                    let should_disable = disabled_list.iter().any(|id| id == snap.manifest.id);
                    if should_disable && snap.state == ModuleState::Active {
                        if sup.disable_module(snap.manifest.id).is_ok() {
                            changed_modules.push((snap.manifest.id, false));
                        }
                    } else if !should_disable
                        && snap.state == ModuleState::Disabled
                        && sup.enable_module(snap.manifest.id).is_ok()
                    {
                        changed_modules.push((snap.manifest.id, true));
                    }
                }
            }
            if !changed_modules.is_empty() {
                if let (Ok(actions), Ok(mut hotkeys)) =
                    (self.runtime.actions.lock(), self.runtime.hotkeys.lock())
                {
                    for &(mid, active) in &changed_modules {
                        if active {
                            hotkeys.resume_module(&actions, mid);
                        } else {
                            hotkeys.suspend_module(&actions, mid);
                        }
                    }
                }
                for &(mid, active) in &changed_modules {
                    self.sync_module_os_hotkeys(mid, active);
                    if mid == "builtin.stash" {
                        self.sync_stash_edge_visibility(cx);
                    }
                }
                if let Ok(hotkeys) = self.runtime.hotkeys.lock() {
                    self.sync_tray_indicator(&hotkeys);
                }
            }
            if self.lexicon_key_loaded
                || self.active_view == ActiveView::Lexicon
                || (self.active_view == ActiveView::Settings
                    && self.settings_tab == SettingsTab::Lexicon)
            {
                self.sync_lexicon_direct_inputs();
            }
            self.sync_catalog_to_launcher();
            self.refresh();
            self.ensure_valid_settings_tab();
            self.sync_window_height(window, cx);
            if show_hint {
                let custom_count = self
                    .theme_registry
                    .entries()
                    .iter()
                    .filter(|e| e.is_custom)
                    .count();
                self.toast_success(if custom_count > 0 {
                    format!("已重载 · {custom_count} 主题")
                } else {
                    "已重载配置".into()
                });
            }
        }
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        let next_mode = match self.theme.mode {
            ThemeMode::SmokedTitanium => AppearanceMode::Light,
            ThemeMode::AnodizedSilver => AppearanceMode::Dark,
        };
        self.set_appearance_mode(next_mode, cx);
    }

    pub(crate) fn toggle_blur_to_hide(&mut self, cx: &mut Context<Self>) {
        self.blur_to_hide = !self.blur_to_hide;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.blur_to_hide = self.blur_to_hide;
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let next = !self.autostart_enabled;
        match set_autostart_enabled(next) {
            Ok(()) => {
                self.autostart_enabled = next;
            }
            Err(err) => {
                self.status_hint = Some(format!("自启设置失败：{err}"));
                self.status_hint_expires_at = None;
            }
        }
        cx.notify();
    }

    pub(crate) fn rescan_apps(&mut self, cx: &mut Context<Self>) {
        let count = self.runtime.launcher.rescan_apps();
        self.refresh();
        self.toast_success(format!("已更新 {count} 个应用"));
        cx.notify();
    }

    pub(crate) fn export_config_bundle(&mut self, cx: &mut Context<Self>) {
        let outcome = self.runtime.config.lock().ok().map(|cfg| {
            let path = cfg.default_bundle_path();
            cfg.export_bundle_to_file(&path)
        });
        match outcome {
            Some(Ok(summary)) => {
                let path_str = summary.path.to_string_lossy().to_string();
                let _ = self.runtime.platform.copy_text(&path_str);
                self.status_hint = Some(format!(
                    "已导出配置包（{} 工作区 / {} 网址，不含本地路径与密钥），路径已复制",
                    summary.workspaces_count, summary.quicklinks_count
                ));
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("导出配置包失败：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    pub(crate) fn import_config_bundle(&mut self, cx: &mut Context<Self>) {
        let outcome = self.runtime.config.lock().ok().map(|mut cfg| {
            let path = cfg.default_bundle_path();
            let report = cfg.import_bundle_from_file(&path)?;
            cfg.shared.normalize_appearance();
            let mode = AppearanceMode::parse(&cfg.shared.appearance_mode);
            let dark_id = cfg.shared.dark_theme.clone();
            let light_id = cfg.shared.light_theme.clone();
            let adv = cfg.shared.advanced.clamped();
            let smart_suggest = cfg.shared.clipboard_smart_suggest;
            Ok::<_, nookim_kernel::ConfigError>((report, mode, dark_id, light_id, adv, smart_suggest))
        });

        match outcome {
            Some(Ok((report, mode, dark_id, light_id, adv, smart_suggest))) => {
                self.appearance_mode = mode;
                self.dark_theme_id = dark_id;
                self.light_theme_id = light_id;
                self.advanced_ui = adv;
                self.apply_resolved_theme(cx);
                self.runtime
                    .clipboard
                    .set_smart_suggest_enabled(smart_suggest);
                self.sync_catalog_to_launcher();
                self.refresh();
                if report.missing_workspace_bindings.is_empty() {
                    self.status_hint = Some("已导入配置包并即时生效".into());
                } else {
                    self.status_hint = Some(format!(
                        "已导入配置包，有 {} 个逻辑工作区待重绑本机目录",
                        report.missing_workspace_bindings.len()
                    ));
                }
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("导入配置包失败（请确认桌面存在 nookim-config-bundle.json）：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    pub(crate) fn rebind_workspace_local_path(
        &mut self,
        workspace_id: String,
        local_path: String,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .runtime
            .config
            .lock()
            .ok()
            .map(|mut cfg| cfg.rebind_workspace_path(&workspace_id, local_path.clone()));
        match res {
            Some(Ok(())) => {
                self.sync_catalog_to_launcher();
                self.refresh();
                self.status_hint = Some(format!("已绑定本地目录：{local_path}"));
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("重绑失败：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    fn sync_catalog_to_launcher(&self) {
        if let Ok(cfg) = self.runtime.config.lock() {
            let workspaces = cfg
                .shared
                .workspaces
                .iter()
                .filter_map(|ws| {
                    let path = cfg.device.workspace_paths.get(&ws.id)?.clone();
                    Some(WorkspaceItem::new(
                        ws.id.clone(),
                        ws.label.clone(),
                        ws.alias.clone(),
                        path,
                    ))
                })
                .collect();
            let quicklinks = cfg
                .shared
                .quicklinks
                .iter()
                .map(|ql| {
                    QuicklinkItem::new(
                        ql.id.clone(),
                        ql.title.clone(),
                        ql.url_template.clone(),
                        ql.keyword.clone(),
                    )
                })
                .collect();
            self.runtime.launcher.set_workspaces(workspaces);
            self.runtime.launcher.set_quicklinks(quicklinks);
        }
    }

    pub(crate) fn add_workspace_path(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let trimmed = raw.trim().trim_matches('"');
        if trimmed.is_empty() {
            self.status_hint = Some("请输入或粘贴本机目录路径".into());
            cx.notify();
            return false;
        }
        let path = Path::new(trimmed);
        if !path.is_dir() {
            self.status_hint = Some(format!("目录不存在：{trimmed}"));
            cx.notify();
            return false;
        }
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("目录")
            .to_string();
        let ws_id = format!(
            "ws.{}.{}",
            label.to_ascii_lowercase().replace(' ', "_"),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() % 10000)
                .unwrap_or(0)
        );
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.workspaces.push(LogicalWorkspace {
                id: ws_id.clone(),
                label: label.clone(),
                alias: None,
            });
            cfg.device
                .workspace_paths
                .insert(ws_id, trimmed.to_string());
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.clear_hint();
        cx.notify();
        true
    }

    pub(crate) fn remove_workspace(&mut self, ws_id: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.workspaces.retain(|w| w.id != ws_id);
            cfg.device.workspace_paths.remove(ws_id);
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        cx.notify();
    }

    pub(crate) fn add_quicklink_url(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let url = raw.trim();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            self.status_hint = Some("请输入以 http:// 或 https:// 开头的网址".into());
            cx.notify();
            return false;
        }
        let host = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("快捷网址")
            .trim_start_matches("www.");
        let ql_id = format!(
            "ql.{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() % 100000)
                .unwrap_or(0)
        );
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.quicklinks.push(Quicklink {
                id: ql_id,
                title: host.to_string(),
                url_template: url.to_string(),
                keyword: None,
            });
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.clear_hint();
        cx.notify();
        true
    }

    pub(crate) fn commit_settings_inline_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.settings_inline_draft.clone() else {
            return;
        };
        let ok = match draft.kind {
            SettingsDraftKind::WorkspacePath => self.add_workspace_path(&draft.value, cx),
            SettingsDraftKind::QuicklinkUrl => self.add_quicklink_url(&draft.value, cx),
            SettingsDraftKind::ClipboardExcludedApp => {
                self.add_clipboard_excluded_app(&draft.value, cx)
            }
            SettingsDraftKind::KeymapExcludedApp => self.add_keymap_excluded_app(&draft.value, cx),
            SettingsDraftKind::LexiconFamiliarDomains => {
                self.set_lexicon_familiar_domains(&draft.value, cx)
            }
        };
        if ok {
            self.clear_settings_draft();
            cx.notify();
        }
    }

    pub(crate) fn set_lexicon_provider(
        &mut self,
        provider: LexiconProvider,
        cx: &mut Context<Self>,
    ) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            if LexiconProvider::parse(&cfg.shared.lexicon_provider) == provider {
                return;
            }
            cfg.shared.lexicon_provider = provider.as_str().to_string();
            let next_default = effective_provider_default_model(
                provider,
                cfg.shared.lexicon_provider_models.get(provider.as_str()),
            );
            cfg.shared.lexicon_model = next_default;
            let _ = cfg.save_all();
        }
        self.clear_settings_draft();
        self.sync_lexicon_direct_inputs();
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn persist_lexicon_api_key_input(&mut self) {
        let provider = self.lexicon_active_provider();
        let trimmed = self.lexicon_api_key_input.trim().to_string();
        if trimmed.is_empty() {
            match clear_provider_api_key(provider) {
                Ok(()) => {
                    self.cached_lexicon_key_source = provider_key_source(provider);
                    self.clear_hint();
                }
                Err(err) => {
                    self.status_hint = Some(err);
                }
            }
        } else {
            match save_provider_api_key(provider, &trimmed) {
                Ok(()) => {
                    self.cached_lexicon_key_source = Some(GeminiKeySource::Keychain);
                    self.clear_hint();
                }
                Err(err) => {
                    self.status_hint = Some(err);
                }
            }
        }
    }

    pub(crate) fn persist_lexicon_base_url_input(&mut self) {
        let trimmed = self
            .lexicon_base_url_input
            .trim()
            .trim_end_matches('/')
            .to_string();
        if let Ok(mut cfg) = self.runtime.config.lock()
            && cfg.shared.lexicon_base_url != trimmed
        {
            cfg.shared.lexicon_base_url = trimmed;
            let _ = cfg.save_all();
        }
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
    }

    pub(crate) fn set_lexicon_default_model(&mut self, model_id: &str, cx: &mut Context<Self>) {
        let clean = model_id.trim();
        if clean.is_empty() {
            return;
        }
        if let Ok(mut cfg) = self.runtime.config.lock() {
            let provider = LexiconProvider::parse(&cfg.shared.lexicon_provider);
            let key = provider.as_str().to_string();
            let mut catalog =
                effective_provider_catalog(provider, cfg.shared.lexicon_provider_models.get(&key));
            let mut enabled = effective_provider_enabled_models(
                provider,
                cfg.shared.lexicon_provider_models.get(&key),
            );
            if !catalog.iter().any(|m| m == clean) {
                catalog.push(clean.to_string());
            }
            if !enabled.iter().any(|m| m == clean) {
                enabled.push(clean.to_string());
            }
            let entry = cfg.shared.lexicon_provider_models.entry(key).or_default();
            entry.catalog_models = catalog;
            entry.enabled_models = enabled;
            entry.default_model = clean.to_string();
            cfg.shared.lexicon_model = clean.to_string();
            let _ = cfg.save_all();
        }
        self.lexicon_state.selected_model = clean.to_string();
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn toggle_lexicon_model_enabled(
        &mut self,
        model_id: &str,
        cx: &mut Context<Self>,
    ) {
        let clean = model_id.trim();
        if clean.is_empty() {
            return;
        }
        let mut next_selected = None;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            let provider = LexiconProvider::parse(&cfg.shared.lexicon_provider);
            let key = provider.as_str().to_string();
            let mut catalog =
                effective_provider_catalog(provider, cfg.shared.lexicon_provider_models.get(&key));
            let mut enabled = effective_provider_enabled_models(
                provider,
                cfg.shared.lexicon_provider_models.get(&key),
            );
            let mut cur_default = effective_provider_default_model(
                provider,
                cfg.shared.lexicon_provider_models.get(&key),
            );
            if enabled.iter().any(|m| m == clean) {
                if enabled.len() <= 1 {
                    self.lexicon_models_fetch_note = Some("至少保留 1 个模型".into());
                    cx.notify();
                    return;
                }
                enabled.retain(|m| m != clean);
                if cur_default == clean {
                    cur_default = enabled.first().cloned().unwrap_or_default();
                }
            } else {
                enabled.push(clean.to_string());
                if cur_default.is_empty() {
                    cur_default = clean.to_string();
                }
            }
            if !catalog.iter().any(|m| m == clean) {
                catalog.push(clean.to_string());
            }
            let entry = cfg.shared.lexicon_provider_models.entry(key).or_default();
            entry.catalog_models = catalog;
            entry.enabled_models = enabled.clone();
            entry.default_model = cur_default.clone();
            cfg.shared.lexicon_model = cur_default.clone();
            let _ = cfg.save_all();
            if !enabled
                .iter()
                .any(|m| m == self.lexicon_state.selected_model.trim())
            {
                next_selected = Some(cur_default);
            }
        }
        if let Some(sel) = next_selected {
            self.lexicon_state.selected_model = sel;
        }
        self.lexicon_models_fetch_note = None;
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn add_lexicon_model_to_active_provider(&mut self, cx: &mut Context<Self>) {
        let clean = self.lexicon_add_model_input.trim().to_string();
        if clean.is_empty() {
            return;
        }
        let mut next_selected = None;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            let provider = LexiconProvider::parse(&cfg.shared.lexicon_provider);
            let key = provider.as_str().to_string();
            let mut catalog =
                effective_provider_catalog(provider, cfg.shared.lexicon_provider_models.get(&key));
            let mut enabled = effective_provider_enabled_models(
                provider,
                cfg.shared.lexicon_provider_models.get(&key),
            );
            let cur_default = effective_provider_default_model(
                provider,
                cfg.shared.lexicon_provider_models.get(&key),
            );
            if !catalog.iter().any(|m| m == &clean) {
                catalog.push(clean.clone());
            }
            if !enabled.iter().any(|m| m == &clean) {
                enabled.push(clean.clone());
            }
            let next_default = if cur_default.is_empty() {
                clean.clone()
            } else {
                cur_default
            };
            let entry = cfg.shared.lexicon_provider_models.entry(key).or_default();
            entry.catalog_models = catalog;
            entry.enabled_models = enabled;
            entry.default_model = next_default.clone();
            if cfg.shared.lexicon_model.trim().is_empty() {
                cfg.shared.lexicon_model = next_default.clone();
            }
            let _ = cfg.save_all();
            if self.lexicon_state.selected_model.trim().is_empty() {
                next_selected = Some(next_default);
            }
        }
        if let Some(sel) = next_selected {
            self.lexicon_state.selected_model = sel;
        }
        self.lexicon_add_model_input.clear();
        self.lexicon_input_select_all = false;
        self.settings_draft_marked_range = None;
        self.lexicon_models_fetch_note = None;
        self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);
        cx.notify();
    }

    pub(crate) fn refresh_lexicon_models_from_provider(&mut self, cx: &mut Context<Self>) {
        if self.lexicon_models_fetching {
            return;
        }
        let provider = self.lexicon_active_provider();
        let api_key = {
            let local = self.lexicon_api_key_input.trim();
            if !local.is_empty() {
                local.to_string()
            } else {
                resolve_provider_api_key(provider)
                    .map(|(k, _)| k)
                    .unwrap_or_default()
            }
        };
        if api_key.is_empty() {
            self.lexicon_models_fetch_note = Some("请先填写 API Key".into());
            cx.notify();
            return;
        }
        let base_url = if provider == LexiconProvider::Custom {
            let local = self.lexicon_base_url_input.trim();
            if !local.is_empty() {
                local.to_string()
            } else {
                self.runtime
                    .config
                    .lock()
                    .map(|c| c.shared.lexicon_base_url.trim().to_string())
                    .unwrap_or_default()
            }
        } else {
            String::new()
        };
        if provider == LexiconProvider::Custom && base_url.is_empty() {
            self.lexicon_models_fetch_note = Some("请先填写接口地址".into());
            cx.notify();
            return;
        }
        let proxy_url = self
            .runtime
            .config
            .lock()
            .ok()
            .and_then(|c| c.device.lexicon_proxy_url.clone());

        self.lexicon_models_fetching = true;
        self.lexicon_models_fetch_note = None;
        cx.notify();

        cx.spawn(async move |weak, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    fetch_provider_models(provider, &base_url, &api_key, proxy_url.as_deref())
                })
                .await;
            let _ = weak.update(cx, |this, cx| {
                this.lexicon_models_fetching = false;
                match outcome {
                    Ok(list) => {
                        if list.is_empty() {
                            this.lexicon_models_fetch_note = Some("接口未返回可用模型".into());
                        } else {
                            if let Ok(mut cfg) = this.runtime.config.lock() {
                                let key = provider.as_str().to_string();
                                let existing = cfg.shared.lexicon_provider_models.get(&key);
                                let existing_enabled_empty =
                                    existing.is_none_or(|e| e.enabled_models.is_empty());
                                let enabled =
                                    if existing_enabled_empty && provider == LexiconProvider::Custom {
                                        list.iter().take(6).cloned().collect()
                                    } else {
                                        effective_provider_enabled_models(provider, existing)
                                    };
                                let existing_default =
                                    effective_provider_default_model(provider, existing);
                                let next_default = if !existing_default.is_empty() {
                                    existing_default
                                } else {
                                    enabled.first().cloned().unwrap_or_default()
                                };
                                let mut catalog = Vec::new();
                                let mut push_unique = |raw: &str| {
                                    let clean = raw.trim();
                                    if !clean.is_empty()
                                        && !catalog.iter().any(|existing: &String| existing == clean)
                                    {
                                        catalog.push(clean.to_string());
                                    }
                                };
                                for m in provider.builtin_catalog_models() {
                                    push_unique(m);
                                }
                                for m in &list {
                                    push_unique(m);
                                }
                                for m in &enabled {
                                    push_unique(m);
                                }
                                let entry =
                                    cfg.shared.lexicon_provider_models.entry(key).or_default();
                                entry.catalog_models = catalog;
                                entry.enabled_models = enabled;
                                entry.default_model = next_default.clone();
                                if LexiconProvider::parse(&cfg.shared.lexicon_provider) == provider
                                    && cfg.shared.lexicon_model.trim().is_empty()
                                    && !next_default.is_empty()
                                {
                                    cfg.shared.lexicon_model = next_default;
                                }
                                let _ = cfg.save_all();
                            }
                            this.last_config_fingerprint =
                                config_dir_fingerprint(&this.runtime.config_dir);
                            if this.lexicon_active_provider() == provider
                                && this.lexicon_state.selected_model.trim().is_empty()
                            {
                                this.lexicon_state.selected_model = this.lexicon_active_model();
                            }
                            this.lexicon_models_fetch_note = None;
                        }
                    }
                    Err(err) => {
                        this.lexicon_models_fetch_note = Some(truncate_chars(&err, 36));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_lexicon_familiar_domains(
        &mut self,
        raw: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let clean = raw.trim();
        if clean.is_empty() {
            self.status_hint = Some("熟区描述不能为空".into());
            cx.notify();
            return false;
        }
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.lexicon_familiar_domains = clean.to_string();
            let _ = cfg.save_all();
        }
        self.status_hint = Some("已更新个人熟区画像".into());
        cx.notify();
        true
    }

    pub(crate) fn reset_lexicon_familiar_domains(&mut self, cx: &mut Context<Self>) {
        let def = default_lexicon_familiar_domains();
        self.set_lexicon_familiar_domains(&def, cx);
    }

    pub(crate) fn commit_lexicon_preset_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.lexicon_preset_draft.take() else {
            return;
        };
        let name = draft.name.trim().to_string();
        let angle = draft.system_angle.trim().to_string();
        let s1 = draft.slot1_label.trim().to_string();
        let s2 = draft.slot2_label.trim().to_string();
        if name.is_empty() || angle.is_empty() || s1.is_empty() || s2.is_empty() {
            self.lexicon_preset_draft = Some(draft);
            self.status_hint = Some("预设名称、拆解口径与两个槽位标题均不能为空".into());
            cx.notify();
            return;
        }
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let id = format!("preset.custom.{ts}");
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.lexicon_presets.push(LexiconPreset {
                id: id.clone(),
                name: name.clone(),
                system_angle: angle,
                slot1_label: s1,
                slot2_label: s2,
            });
            cfg.shared.lexicon_default_preset = id;
            let _ = cfg.save_all();
        }
        self.settings_draft_marked_range = None;
        self.status_hint = Some(format!("已新建并启用范式：{name}"));
        cx.notify();
    }

    pub(crate) fn export_lexicon_json(&mut self, cx: &mut Context<Self>) {
        let path = self.runtime.config_dir.join("nookim-lexicon-bundle.json");
        match self.runtime.lexicon.export_bundle_json() {
            Ok(json) => match std::fs::write(&path, json) {
                Ok(()) => {
                    let p_str = path.to_string_lossy().to_string();
                    self.runtime.clipboard.mark_self_copied(&p_str);
                    let _ = self.runtime.platform.copy_text(&p_str);
                    self.status_hint = Some(format!("已导出词库 JSON（路径已复制）：{p_str}"));
                }
                Err(e) => self.status_hint = Some(format!("写入词库文件失败：{e}")),
            },
            Err(e) => self.status_hint = Some(e),
        }
        cx.notify();
    }

    pub(crate) fn import_lexicon_json(&mut self, cx: &mut Context<Self>) {
        let path = self.runtime.config_dir.join("nookim-lexicon-bundle.json");
        match std::fs::read_to_string(&path) {
            Ok(raw) => match self.runtime.lexicon.import_bundle_json(&raw) {
                Ok(n) => {
                    self.status_hint = Some(format!("已从 nookim-lexicon-bundle.json 导入 {n} 条词条"));
                }
                Err(e) => self.status_hint = Some(e),
            },
            Err(e) => {
                self.status_hint = Some(format!(
                    "未找到 {}：{e}",
                    path.display()
                ));
            }
        }
        cx.notify();
    }

    pub(crate) fn export_lexicon_markdown(&mut self, cx: &mut Context<Self>) {
        let path = self.runtime.config_dir.join("nookim-lexicon.md");
        let md = self.runtime.lexicon.export_all_markdown();
        match std::fs::write(&path, md) {
            Ok(()) => {
                let p_str = path.to_string_lossy().to_string();
                self.runtime.clipboard.mark_self_copied(&p_str);
                let _ = self.runtime.platform.copy_text(&p_str);
                self.status_hint = Some(format!("已导出 Markdown 卡片包（路径已复制）：{p_str}"));
            }
            Err(e) => self.status_hint = Some(format!("导出 Markdown 失败：{e}")),
        }
        cx.notify();
    }

    pub(crate) fn open_config_directory(&mut self, cx: &mut Context<Self>) {
        let path_str = self.runtime.config_dir.to_string_lossy().to_string();
        if let Err(err) = self.runtime.platform.open_external(&path_str) {
            self.status_hint = Some(format!("打开配置目录失败：{err}"));
            self.status_hint_expires_at = None;
            cx.notify();
        }
    }

    pub(crate) fn open_system_permission(
        &mut self,
        kind: nookim_sdk::PermissionKind,
        cx: &mut Context<Self>,
    ) {
        if let Err(err) = self.runtime.platform.open_permission_settings(kind) {
            self.status_hint = Some(format!("打开系统权限设置失败：{err}"));
        }
        cx.notify();
    }

    pub(crate) fn remove_quicklink(&mut self, ql_id: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.quicklinks.retain(|q| q.id != ql_id);
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        cx.notify();
    }

    pub(crate) fn toggle_hotkey_recording(&mut self, action_id: &str, cx: &mut Context<Self>) {
        if self.recording_action_id.as_deref() == Some(action_id) {
            self.recording_action_id = None;
        } else {
            self.recording_action_id = Some(action_id.to_string());
            self.status_hint = Some("请直接按下新的组合键（Esc 取消）".into());
        }
        cx.notify();
    }

    fn apply_recorded_hotkey(
        &mut self,
        action_id: &str,
        candidate: HotkeySpec,
        cx: &mut Context<Self>,
    ) {
        let static_err = match (self.runtime.actions.lock(), self.runtime.hotkeys.lock()) {
            (Ok(actions), Ok(hotkeys)) => hotkeys.check_conflict(&actions, action_id, &candidate),
            _ => None,
        };
        if let Some(conflict) = static_err {
            self.status_hint = Some(format!("绑定拦截：{}（原绑定已保留）", conflict.summary()));
            self.recording_action_id = None;
            cx.notify();
            return;
        }

        let is_window_action = action_id.starts_with("window.");
        if action_id == ACTION_LAUNCHER_TOGGLE
            || action_id == ACTION_SCREENSHOT_CAPTURE
            || action_id == ACTION_CLIPBOARD_OPEN
            || is_window_action
        {
            let prev_binding = self
                .runtime
                .hotkeys
                .lock()
                .ok()
                .and_then(|r| r.get(action_id).and_then(|e| e.binding.clone()));

            let status = if action_id == ACTION_LAUNCHER_TOGGLE {
                self.runtime.daemon.rebind_launcher_hotkey(Some(&candidate))
            } else if action_id == ACTION_SCREENSHOT_CAPTURE {
                self.runtime
                    .daemon
                    .rebind_screenshot_hotkey(Some(&candidate))
            } else if action_id == ACTION_CLIPBOARD_OPEN {
                self.runtime
                    .daemon
                    .rebind_clipboard_hotkey(Some(&candidate))
            } else {
                self.runtime
                    .daemon
                    .rebind_action_hotkey(action_id, Some(&candidate))
            };
            if let Some(conflict_note) = status.conflict_note {
                if let Some(prev) = prev_binding.as_ref() {
                    if action_id == ACTION_LAUNCHER_TOGGLE {
                        let _ = self.runtime.daemon.rebind_launcher_hotkey(Some(prev));
                    } else if action_id == ACTION_SCREENSHOT_CAPTURE {
                        let _ = self.runtime.daemon.rebind_screenshot_hotkey(Some(prev));
                    } else if action_id == ACTION_CLIPBOARD_OPEN {
                        let _ = self.runtime.daemon.rebind_clipboard_hotkey(Some(prev));
                    } else {
                        let _ = self.runtime.daemon.rebind_action_hotkey(action_id, Some(prev));
                    }
                }
                self.status_hint = Some(format!("{conflict_note}（已保留原快捷键）"));
                self.recording_action_id = None;
                cx.notify();
                return;
            }
        }

        if let (Ok(actions), Ok(mut hotkeys)) =
            (self.runtime.actions.lock(), self.runtime.hotkeys.lock())
            && hotkeys.bind(&actions, action_id, candidate.clone()).is_ok()
        {
            if let Ok(mut cfg) = self.runtime.config.lock() {
                cfg.platform
                    .hotkeys
                    .insert(action_id.to_string(), Some(candidate.canonical()));
                let _ = cfg.save_all();
            }
            self.sync_tray_indicator(&hotkeys);
        }

        self.clear_hint();
        self.recording_action_id = None;
        cx.notify();
    }

    pub(crate) fn clear_hotkey(&mut self, action_id: &str, cx: &mut Context<Self>) {
        if action_id == ACTION_LAUNCHER_TOGGLE {
            let _ = self.runtime.daemon.rebind_launcher_hotkey(None);
        } else if action_id == ACTION_SCREENSHOT_CAPTURE {
            let _ = self.runtime.daemon.rebind_screenshot_hotkey(None);
        } else if action_id == ACTION_CLIPBOARD_OPEN {
            let _ = self.runtime.daemon.rebind_clipboard_hotkey(None);
        } else if action_id.starts_with("window.") {
            let _ = self.runtime.daemon.rebind_action_hotkey(action_id, None);
        }
        if let Ok(mut hotkeys) = self.runtime.hotkeys.lock() {
            hotkeys.unbind(action_id);
            self.sync_tray_indicator(&hotkeys);
        }
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.hotkeys.insert(action_id.to_string(), None);
            let _ = cfg.save_all();
        }
        self.recording_action_id = None;
        self.clear_hint();
        cx.notify();
    }

    pub(crate) fn reset_hotkey_default(&mut self, action_id: &str, cx: &mut Context<Self>) {
        let default_spec = self.runtime.actions.lock().ok().and_then(|a| {
            a.get(action_id)
                .and_then(|s| s.default_hotkey.as_deref())
                .and_then(HotkeySpec::parse)
        });

        if let Some(spec) = default_spec {
            self.apply_recorded_hotkey(action_id, spec, cx);
        } else {
            self.clear_hotkey(action_id, cx);
        }
    }

    pub(crate) fn reset_all_window_snap_hotkeys(&mut self, cx: &mut Context<Self>) {
        for act in WindowSnapAction::ALL {
            self.reset_hotkey_default(act.action_id(), cx);
        }
        self.toast_success("已恢复默认键位");
        cx.notify();
    }

    pub(crate) fn refresh(&mut self) {
        if let Ok(mut sup) = self.runtime.supervisor.lock() {
            if self.active_view == ActiveView::Launcher {
                let effective_query = match self.launcher_scope {
                    LauncherScope::All => self.query.clone(),
                    LauncherScope::Ssh => {
                        if self.query.trim().is_empty() {
                            "ssh".into()
                        } else {
                            format!("ssh {}", self.query)
                        }
                    }
                    LauncherScope::Ports => {
                        let prefix = self.proc_filter_tab.query_prefix();
                        if self.query.trim().is_empty() {
                            prefix.into()
                        } else {
                            format!("{prefix} {}", self.query)
                        }
                    }
                    LauncherScope::Translate => String::new(),
                };
                if self.launcher_scope == LauncherScope::Translate
                    || (self.launcher_scope == LauncherScope::All && self.query.trim().is_empty())
                {
                    self.hits = Vec::new();
                } else {
                    let mut raw_hits = sup.query(&effective_query, None);
                    if self.launcher_scope == LauncherScope::All {
                        let shell_hits =
                            build_shell_settings_hits(&self.query, &self.runtime.config_dir);
                        if !shell_hits.is_empty() {
                            let mut merged = shell_hits;
                            merged.extend(raw_hits);
                            raw_hits = merged;
                        }
                    }
                    self.hits = partition_launcher_hits(
                        raw_hits,
                        self.launcher_scope,
                        &self.query,
                        &self.advanced_ui,
                    );
                }
            } else {
                self.hits = Vec::new();
            }
            self.modules = sup.snapshots();
            if self.selected >= self.hits.len() {
                self.selected = 0;
            }
            if let Some(pending) = &self.pending_confirm {
                let still_matches = self.hits.get(self.selected).is_some_and(|h| {
                    h.module_id == pending.module_id
                        && (h.primary_action.id == pending.action_id
                            || h.secondary_actions
                                .iter()
                                .any(|a| a.id == pending.action_id))
                });
                if !still_matches {
                    self.pending_confirm = None;
                }
            }
        }
        if self.active_view == ActiveView::Clipboard {
            self.clipboard_records = self.runtime.clipboard.records(&self.query);
            if self.clipboard_selected >= self.clipboard_records.len() {
                self.clipboard_selected = 0;
            }
        }
        if self.active_view == ActiveView::Snippets {
            self.snippet_items = self.runtime.snippets.search(&self.query);
            if self.snippet_selected >= self.snippet_items.len() {
                self.snippet_selected = 0;
            }
        }
        if self.active_view == ActiveView::Lexicon {
            self.lexicon_on_archive_query_changed();
        }
    }

    pub(crate) fn set_window_gap_px(&mut self, gap_px: u32, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.window_gap_px = gap_px;
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn set_ssh_terminal_app(&mut self, app: Option<String>, cx: &mut Context<Self>) {
        self.runtime.ssh.set_preferred_terminal(app.clone());
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.ssh_terminal_app = app;
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn set_ai_model_mirror(&mut self, mirror: ModelMirror, cx: &mut Context<Self>) {
        let custom = self
            .runtime
            .config
            .lock()
            .ok()
            .and_then(|c| c.device.ai_custom_mirror_url.clone());
        self.runtime.model_hub.set_mirror(mirror, custom);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_model_mirror = mirror.as_config_str().into();
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn set_ai_idle_unload_secs(&mut self, secs: u64, cx: &mut Context<Self>) {
        self.runtime.ocr_translate.set_idle_unload_secs(secs);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_idle_unload_secs = secs;
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn set_ai_translate_tier(&mut self, tier: ModelAssetId, cx: &mut Context<Self>) {
        self.runtime.ocr_translate.set_translate_tier(tier);
        let key = match tier {
            ModelAssetId::HyMt2Light2Bit => "hy-mt2-1.8b-2bit",
            _ => "hy-mt3-1.8b-q4_k_m",
        };
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_translate_tier = key.into();
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn toggle_module(
        &mut self,
        module_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut new_state = None;
        if let Ok(mut sup) = self.runtime.supervisor.lock() {
            match sup.toggle_module(module_id) {
                Ok(state) => {
                    if let ModuleState::Faulted(err) = &state {
                        self.status_hint = Some(err.clone());
                        self.status_hint_expires_at = None;
                    }
                    new_state = Some(state);
                }
                Err(err) => {
                    self.status_hint = Some(err);
                    self.status_hint_expires_at = None;
                }
            }
        }
        if let Some(state) = new_state {
            if let Ok(mut cfg) = self.runtime.config.lock() {
                match state {
                    ModuleState::Disabled => {
                        if !cfg
                            .platform
                            .disabled_modules
                            .iter()
                            .any(|id| id == module_id)
                        {
                            cfg.platform.disabled_modules.push(module_id.to_string());
                        }
                    }
                    ModuleState::Active => {
                        cfg.platform.disabled_modules.retain(|id| id != module_id);
                    }
                    _ => {}
                }
                let _ = cfg.save_all();
            }
            self.last_config_fingerprint = config_dir_fingerprint(&self.runtime.config_dir);

            if let (Ok(actions), Ok(mut hotkeys)) =
                (self.runtime.actions.lock(), self.runtime.hotkeys.lock())
            {
                match state {
                    ModuleState::Disabled => hotkeys.suspend_module(&actions, module_id),
                    ModuleState::Active => hotkeys.resume_module(&actions, module_id),
                    _ => {}
                }
            }
            if matches!(state, ModuleState::Active | ModuleState::Disabled) {
                self.sync_module_os_hotkeys(module_id, state == ModuleState::Active);
                if module_id == "builtin.stash" {
                    self.sync_stash_edge_visibility(cx);
                }
            }
            if let Ok(hotkeys) = self.runtime.hotkeys.lock() {
                self.sync_tray_indicator(&hotkeys);
            }
        }
        self.refresh();
        self.ensure_valid_settings_tab();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn toggle_keymap_enabled(&mut self, cx: &mut Context<Self>) {
        let cur = self.runtime.keymap.state();
        let enable = matches!(
            cur,
            KeymapRuntimeState::Disabled
                | KeymapRuntimeState::EmergencyStopped
                | KeymapRuntimeState::Faulted(_)
        );

        if enable {
            match self.runtime.keymap.start() {
                Ok(()) => {
                    if let Ok(mut cfg) = self.runtime.config.lock() {
                        cfg.platform.windows_mac_keymap_enabled = true;
                        let _ = cfg.save_all();
                    }
                    if let Ok(mut hk) = self.runtime.hotkeys.lock() {
                        hk.set_windows_mac_keymap_active(true);
                        self.sync_tray_indicator(&hk);
                    }
                    self.status_hint = Some("已启用 Windows Mac 键位层（独立子进程运行）".into());
                }
                Err(reason) => {
                    self.status_hint = Some(reason);
                }
            }
        } else {
            self.runtime.keymap.stop();
            if let Ok(mut cfg) = self.runtime.config.lock() {
                cfg.platform.windows_mac_keymap_enabled = false;
                let _ = cfg.save_all();
            }
            if let Ok(mut hk) = self.runtime.hotkeys.lock() {
                hk.set_windows_mac_keymap_active(false);
                self.sync_tray_indicator(&hk);
            }
            self.status_hint = Some("已关闭 Mac 键位并彻底退出 Worker 进程".into());
        }
        cx.notify();
    }

    pub(crate) fn toggle_keymap_pause(&mut self, cx: &mut Context<Self>) {
        match self.runtime.keymap.state() {
            KeymapRuntimeState::Paused => {
                self.runtime.keymap.set_paused(false);
                self.status_hint = Some("已恢复 Mac 键位".into());
            }
            KeymapRuntimeState::Active
            | KeymapRuntimeState::SuspendedApp(_)
            | KeymapRuntimeState::SuspendedElevated => {
                self.runtime.keymap.set_paused(true);
                self.status_hint = Some("已暂停 Mac 键位（原生键盘已恢复）".into());
            }
            _ => {
                self.status_hint = Some("Mac 键位当前未启用".into());
            }
        }
        cx.notify();
    }

    pub(crate) fn emergency_stop_keymap(&mut self, cx: &mut Context<Self>) {
        self.runtime.keymap.emergency_stop();
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.windows_mac_keymap_enabled = false;
            let _ = cfg.save_all();
        }
        if let Ok(mut hk) = self.runtime.hotkeys.lock() {
            hk.set_windows_mac_keymap_active(false);
            self.sync_tray_indicator(&hk);
        }
        self.status_hint = Some("已执行紧急停止：全部合成键已释放，键盘恢复原生".into());
        cx.notify();
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn add_keymap_excluded_app(&mut self, raw: &str, cx: &mut Context<Self>) -> bool {
        let proc_name = raw.trim().trim_matches('"');
        if proc_name.is_empty() || proc_name.len() > 80 {
            self.status_hint = Some("请输入有效进程名（例如 mstsc.exe）".into());
            cx.notify();
            return false;
        }
        let clean = Path::new(proc_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(proc_name)
            .to_string();
        if let Ok(mut cfg) = self.runtime.config.lock()
            && !cfg
                .platform
                .keymap_excluded_apps
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&clean))
        {
            cfg.platform.keymap_excluded_apps.push(clean.clone());
            let _ = cfg.save_all();
            self.runtime
                .keymap
                .update_excluded_apps(cfg.platform.keymap_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已加入自动挂起排除名单：{clean}"));
        cx.notify();
        true
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn add_excluded_app_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let raw = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        self.add_keymap_excluded_app(&raw, cx);
    }

    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    pub(crate) fn remove_excluded_app(&mut self, app_name: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform
                .keymap_excluded_apps
                .retain(|x| !x.eq_ignore_ascii_case(app_name));
            let _ = cfg.save_all();
            self.runtime
                .keymap
                .update_excluded_apps(cfg.platform.keymap_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已从排除名单移除：{app_name}"));
        cx.notify();
    }

    fn sync_tray_indicator(&self, hotkeys: &HotkeyRegistry) {
        let hk_status = self.runtime.daemon.hotkey_status();
        let active_hk = hk_status.active_hotkey.as_deref().unwrap_or("未绑定");
        let km_state = self.runtime.keymap.state();

        let (tray_state, tip) = if hotkeys.has_any_conflict()
            || hk_status.conflict_note.is_some()
            || matches!(
                km_state,
                KeymapRuntimeState::Faulted(_) | KeymapRuntimeState::EmergencyStopped
            ) {
            (
                TrayState::Attention,
                format!(
                    "桌角 · Nookim（{} · {active_hk}）",
                    km_state.display_label()
                ),
            )
        } else if matches!(
            km_state,
            KeymapRuntimeState::Paused
                | KeymapRuntimeState::SuspendedApp(_)
                | KeymapRuntimeState::SuspendedElevated
        ) {
            (
                TrayState::Paused,
                format!("桌角 · Nookim（Mac 键位{}）", km_state.display_label()),
            )
        } else {
            (TrayState::Normal, format!("桌角 · Nookim（{active_hk}）"))
        };

        self.runtime.daemon.set_tray_state(tray_state, &tip);
    }

    pub(crate) fn execute_module_action(
        &mut self,
        module_id: &str,
        action_id: &str,
        payload: Payload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if module_id == "shell.settings" {
            match action_id {
                "open_settings" => {
                    self.switch_view(ActiveView::Settings, window, cx);
                }
                "open_config_dir" => {
                    self.open_config_directory(cx);
                    self.hide_window(false, window, cx);
                }
                _ => {}
            }
            return;
        }

        if module_id == "builtin.window_mgr"
            && let Some(snap_act) = WindowSnapAction::from_action_id(action_id)
        {
            let target = self
                .previous_frontmost
                .clone()
                .unwrap_or_default();
            let gap_px = self
                .runtime
                .config
                .lock()
                .map(|c| c.shared.window_gap_px)
                .unwrap_or(0);
            match self
                .runtime
                .window_mgr
                .execute_snap(snap_act, &target, gap_px)
            {
                Ok(msg) => {
                    self.status_hint = Some(msg);
                    self.hide_window(true, window, cx);
                }
                Err(err) => {
                    self.status_hint = Some(err);
                    cx.notify();
                }
            }
            return;
        }

        let translate_seed = strip_translate_prefix(self.query.trim()).map(|s| s.to_string());

        let outcome = if let Ok(mut sup) = self.runtime.supervisor.lock() {
            sup.execute(module_id, action_id, payload)
        } else {
            return;
        };

        match outcome {
            Ok(ActionOutcome::OpenSurface(handle)) => {
                match handle.surface_id.as_str() {
                    "clipboard.history" => self.switch_view(ActiveView::Clipboard, window, cx),
                    "capture.overlay" => self.trigger_screenshot_capture(window, cx),
                    "scratchpad.main" => self.switch_view(ActiveView::Scratchpad, window, cx),
                    "snippets.main" => self.switch_view(ActiveView::Snippets, window, cx),
                    "stash.main" => {
                        self.expand_stash_edge(cx);
                        self.hide_window(true, window, cx);
                    }
                    "lexicon.main" => {
                        self.switch_view(ActiveView::Lexicon, window, cx);
                    }
                    "ocr_translate.main" => {
                        self.switch_view(ActiveView::OcrTranslate, window, cx);
                        if action_id == "translate_open"
                            && let Some(txt) = translate_seed
                        {
                            self.run_translate_text(txt, cx);
                        }
                    }
                    "peer_link.main" => self.switch_view(ActiveView::PeerLink, window, cx),
                    "sync_overview" => {
                        self.settings_tab = SettingsTab::SyncData;
                        self.switch_view(ActiveView::Settings, window, cx);
                    }
                    _ => {}
                }
            }
            Ok(ActionOutcome::OpenExternalUrl(url)) => {
                let _ = self.runtime.platform.open_external(&url);
                self.hide_window(false, window, cx);
            }
            Ok(ActionOutcome::SpawnDetached { program, args }) => {
                match self.runtime.platform.spawn_detached(&program, &args) {
                    Ok(()) => {
                        self.status_hint = None;
                        self.hide_window(false, window, cx);
                    }
                    Err(err) => {
                        self.status_hint = Some(format!("启动失败：{err}"));
                        cx.notify();
                    }
                }
            }
            Ok(ActionOutcome::CopyToClipboard(text)) => {
                self.runtime.clipboard.mark_self_copied(&text);
                let _ = self.runtime.platform.copy_text(&text);
                self.status_hint = Some("已复制到剪贴板".into());
                self.hide_window(true, window, cx);
            }
            Ok(ActionOutcome::AutoPaste(text)) => {
                self.perform_auto_paste(text, cx);
            }
            Ok(ActionOutcome::StatusHint(msg)) => {
                if module_id == "builtin.proc" {
                    if action_id.starts_with("kill_tree::") {
                        self.toast_success("已结束进程");
                    } else if action_id == "refresh" {
                        self.flash_hint("已刷新列表");
                    } else {
                        self.flash_hint(&msg);
                    }
                } else {
                    self.status_hint = Some(msg);
                    self.status_hint_expires_at = Some(Instant::now() + Duration::from_millis(2400));
                }
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            Ok(ActionOutcome::Done) => {
                self.status_hint = None;
                self.hide_window(false, window, cx);
            }
            Ok(_) => {
                self.status_hint = Some("已执行".into());
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            Err(err) => {
                self.status_hint = Some(err.to_string());
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
        }
    }

    fn arm_or_execute_hit_action(
        &mut self,
        hit: &QueryHit,
        action_id: &str,
        label: &str,
        requires_confirmation: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_armed = self.pending_confirm.as_ref().is_some_and(|p| {
            p.module_id == hit.module_id && p.action_id == action_id
        });
        if requires_confirmation && !already_armed {
            self.confirm_epoch = self.confirm_epoch.wrapping_add(1);
            self.pending_confirm = Some(PendingConfirmAction {
                module_id: hit.module_id.clone(),
                action_id: action_id.to_string(),
                label: label.to_string(),
                target_title: hit.title.clone(),
                armed_at: Instant::now(),
                epoch: self.confirm_epoch,
            });
            self.toast.clear();
            self.status_hint = None;
            self.status_hint_expires_at = None;
            self.sync_window_height(window, cx);
            cx.notify();
            return;
        }
        self.pending_confirm = None;
        self.execute_module_action(
            &hit.module_id,
            action_id,
            Payload::Text(hit.title.clone()),
            window,
            cx,
        );
    }

    pub(crate) fn confirm_pending_action(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(pending) = self.pending_confirm.clone()
            && let Some(hit) = self.hits.get(self.selected).cloned()
            && hit.module_id == pending.module_id
        {
            self.pending_confirm = None;
            self.execute_module_action(
                &hit.module_id,
                &pending.action_id,
                Payload::Text(hit.title),
                window,
                cx,
            );
            return true;
        }
        false
    }

    fn selected_kill_action(hit: &QueryHit) -> Option<&nookim_sdk::Action> {
        if hit.primary_action.id.starts_with("kill_tree::") {
            Some(&hit.primary_action)
        } else {
            hit.secondary_actions
                .iter()
                .find(|a| a.id.starts_with("kill_tree::"))
        }
    }

    pub(crate) fn run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_view == ActiveView::Clipboard {
            self.auto_paste_selected_clipboard(window, cx);
            return;
        }
        if self.active_view == ActiveView::Lexicon {
            return;
        }
        if self.confirm_pending_action(window, cx) {
            return;
        }
        let Some(hit) = self.hits.get(self.selected).cloned() else {
            return;
        };
        self.arm_or_execute_hit_action(
            &hit,
            &hit.primary_action.id,
            &hit.primary_action.label,
            hit.primary_action.requires_confirmation,
            window,
            cx,
        );
    }

    fn current_popover_actions(&self) -> Vec<PopoverAction> {
        let mut items = Vec::new();

        if self.active_view == ActiveView::Clipboard {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipAutoPaste,
                    icon_path: "icons/copy.svg",
                    label: "回贴到前序窗口".into(),
                    hint: "↵",
                });
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipCopyOnly,
                    icon_path: "icons/clipboard.svg",
                    label: if rec.kind == ClipboardKind::Image {
                        "仅复制图片".into()
                    } else {
                        "仅复制纯文本".into()
                    },
                    hint: "复制",
                });
                if rec.kind == ClipboardKind::Image {
                    if self.is_module_active("builtin.screenshot") {
                        items.push(PopoverAction {
                            kind: PopoverActionKind::ClipPinImage,
                            icon_path: "icons/pin.svg",
                            label: "钉图到桌面".into(),
                            hint: if cfg!(target_os = "macos") {
                                "⌘P"
                            } else {
                                "Ctrl+P"
                            },
                        });
                    }
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipRevealImage,
                        icon_path: "icons/folder.svg",
                        label: "打开图片文件".into(),
                        hint: "",
                    });
                } else if rec.kind == ClipboardKind::Json {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipJsonPretty,
                        icon_path: "icons/braces.svg",
                        label: "格式化 JSON 并回贴".into(),
                        hint: "JSON",
                    });
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipJsonCompact,
                        icon_path: "icons/braces.svg",
                        label: "压缩单行 JSON 并回贴".into(),
                        hint: "压缩",
                    });
                } else if rec.kind == ClipboardKind::Timestamp {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipTimestampCopy,
                        icon_path: "icons/clock.svg",
                        label: "回贴可读时间".into(),
                        hint: "时间",
                    });
                } else if rec.kind == ClipboardKind::Color {
                    if let Some((_, converted)) = parse_and_convert_color(&rec.content) {
                        items.push(PopoverAction {
                            kind: PopoverActionKind::ClipColorConvert,
                            icon_path: "icons/sparkles.svg",
                            label: format!("回贴转换色值（{converted}）"),
                            hint: if cfg!(target_os = "macos") {
                                "⌘R"
                            } else {
                                "Ctrl+R"
                            },
                        });
                    }
                } else if rec.kind == ClipboardKind::Url {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipOpenUrl,
                        icon_path: "icons/globe.svg",
                        label: "浏览器打开链接".into(),
                        hint: "打开",
                    });
                }
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipTogglePin,
                    icon_path: "icons/pin.svg",
                    label: if rec.pinned { "取消置顶" } else { "置顶该条" }.into(),
                    hint: "置顶",
                });
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipDelete,
                    icon_path: "icons/trash.svg",
                    label: "删除该条记录".into(),
                    hint: "删除",
                });
            }
            items.push(PopoverAction {
                kind: PopoverActionKind::ClipClearUnpinned,
                icon_path: "icons/trash.svg",
                label: "清空未置顶历史".into(),
                hint: "清空",
            });
            return items;
        }

        if self.active_view == ActiveView::Lexicon {
            items.push(PopoverAction {
                kind: PopoverActionKind::LexiconNewQuestion,
                icon_path: "icons/plus.svg",
                label: "新建提问".into(),
                hint: "",
            });
            items.push(PopoverAction {
                kind: PopoverActionKind::LexiconOpenLibrary,
                icon_path: "icons/book.svg",
                label: "打开词库书架".into(),
                hint: "",
            });
            items.push(PopoverAction {
                kind: PopoverActionKind::LexiconTogglePin,
                icon_path: "icons/pin.svg",
                label: if self.lexicon_state.pin_stay_open {
                    "取消钉住浮窗".into()
                } else {
                    "钉住浮窗对照".into()
                },
                hint: if cfg!(target_os = "macos") { "⌘P" } else { "Ctrl+P" },
            });
            items.push(PopoverAction {
                kind: PopoverActionKind::LexiconOpenSettings,
                icon_path: "icons/settings.svg",
                label: "术语簿密钥与模型设置".into(),
                hint: "",
            });
            return items;
        }

        if self.active_view == ActiveView::Launcher
            && let Some(hit) = self.hits.get(self.selected)
        {
            items.push(PopoverAction {
                kind: PopoverActionKind::ModuleAction {
                    module_id: hit.module_id.clone(),
                    action_id: hit.primary_action.id.clone(),
                },
                icon_path: resolve_icon_path(&hit.primary_action.icon),
                label: format!("{} · {}", hit.primary_action.label, hit.title),
                hint: "↵",
            });
            for sec in &hit.secondary_actions {
                items.push(PopoverAction {
                    kind: PopoverActionKind::ModuleAction {
                        module_id: hit.module_id.clone(),
                        action_id: sec.id.clone(),
                    },
                    icon_path: resolve_icon_path(&sec.icon),
                    label: sec.label.clone(),
                    hint: "",
                });
            }
            items.push(PopoverAction {
                kind: PopoverActionKind::CopyTitle,
                icon_path: "icons/copy.svg",
                label: "复制标题".into(),
                hint: "复制",
            });
        }
        if self.is_module_active("builtin.clipboard") {
            items.push(PopoverAction {
                kind: PopoverActionKind::OpenClipboard,
                icon_path: "icons/clipboard.svg",
                label: "打开剪贴板历史".into(),
                hint: if cfg!(target_os = "macos") {
                    "⌥V"
                } else {
                    "Ctrl+Shift+V"
                },
            });
        }
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleSettings,
            icon_path: "icons/settings.svg",
            label: if self.active_view == ActiveView::Settings {
                "返回主搜索".into()
            } else {
                "设置中心".into()
            },
            hint: if cfg!(target_os = "macos") {
                "⌘,"
            } else {
                "Ctrl+,"
            },
        });
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleBlur,
            icon_path: "icons/sliders.svg",
            label: if self.blur_to_hide {
                "暂停失焦收起".into()
            } else {
                "开启失焦收起".into()
            },
            hint: "窗口",
        });
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleTheme,
            icon_path: "icons/command.svg",
            label: match self.theme.mode {
                ThemeMode::SmokedTitanium => "切换阳极亮银主题".into(),
                ThemeMode::AnodizedSilver => "切换烟熏钛灰主题".into(),
            },
            hint: "外观",
        });
        items
    }

    fn run_popover_action(
        &mut self,
        kind: PopoverActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_menu_open = false;
        match kind {
            PopoverActionKind::ModuleAction {
                module_id,
                action_id,
            } => {
                if let Some(hit) = self.hits.get(self.selected).cloned()
                    && hit.module_id == module_id
                {
                    let matched = if hit.primary_action.id == action_id {
                        Some(hit.primary_action.clone())
                    } else {
                        hit.secondary_actions
                            .iter()
                            .find(|a| a.id == action_id)
                            .cloned()
                    };
                    if let Some(act) = matched {
                        self.arm_or_execute_hit_action(
                            &hit,
                            &act.id,
                            &act.label,
                            act.requires_confirmation,
                            window,
                            cx,
                        );
                        return;
                    }
                }
                let payload_text = self
                    .hits
                    .get(self.selected)
                    .map(|h| h.title.clone())
                    .unwrap_or_default();
                self.execute_module_action(
                    &module_id,
                    &action_id,
                    Payload::Text(payload_text),
                    window,
                    cx,
                );
            }
            PopoverActionKind::CopyTitle => {
                if let Some(hit) = self.hits.get(self.selected) {
                    self.runtime.clipboard.mark_self_copied(&hit.title);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(hit.title.clone()));
                    self.status_hint = Some("已复制".into());
                }
                self.hide_window(true, window, cx);
            }
            PopoverActionKind::ClipAutoPaste => {
                self.auto_paste_selected_clipboard(window, cx);
            }
            PopoverActionKind::ClipCopyOnly => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() {
                    if rec.kind == ClipboardKind::Image
                        && let Some(path) = rec.image_path
                    {
                        self.runtime.clipboard.mark_self_copied_image(&path);
                        let _ = nookim_platform::copy_png_file_to_clipboard(&path);
                        self.status_hint = Some("已复制图片".into());
                    } else {
                        self.runtime.clipboard.mark_self_copied(&rec.content);
                        let _ = self.runtime.platform.copy_text(&rec.content);
                        self.status_hint = Some("已复制纯文本".into());
                    }
                }
                self.hide_window(true, window, cx);
            }
            PopoverActionKind::ClipPinImage => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(path) = rec.image_path
                {
                    self.pin_clipboard_image(&path, window, cx);
                }
            }
            PopoverActionKind::ClipRevealImage => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(path) = rec.image_path
                {
                    let _ = self
                        .runtime
                        .platform
                        .open_external(&path.to_string_lossy());
                    self.hide_window(false, window, cx);
                }
            }
            PopoverActionKind::ClipJsonPretty => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(pretty) = format_json_pretty(&rec.content)
                {
                    self.perform_auto_paste(pretty, cx);
                }
            }
            PopoverActionKind::ClipJsonCompact => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(compact) = format_json_compact(&rec.content)
                {
                    self.perform_auto_paste(compact, cx);
                }
            }
            PopoverActionKind::ClipTimestampCopy => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some((_, formatted)) = parse_unix_timestamp(&rec.content)
                {
                    self.perform_auto_paste(formatted, cx);
                }
            }
            PopoverActionKind::ClipColorConvert => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some((_, converted)) = parse_and_convert_color(&rec.content)
                {
                    self.perform_auto_paste(converted, cx);
                }
            }
            PopoverActionKind::ClipOpenUrl => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() {
                    let _ = self.runtime.platform.open_external(rec.content.trim());
                    self.hide_window(false, window, cx);
                }
            }
            PopoverActionKind::ClipTogglePin => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                    let id = rec.id;
                    self.toggle_clipboard_pin(id, cx);
                }
            }
            PopoverActionKind::ClipDelete => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                    let id = rec.id;
                    self.delete_clipboard_item(id, cx);
                }
            }
            PopoverActionKind::ClipClearUnpinned => {
                self.clear_unpinned_clipboard(cx);
            }
            PopoverActionKind::LexiconNewQuestion => {
                self.lexicon_start_fresh(window, cx);
            }
            PopoverActionKind::LexiconOpenLibrary => {
                self.lexicon_browse(Vec::new(), true, window, cx);
            }
            PopoverActionKind::LexiconTogglePin => {
                self.lexicon_state.pin_stay_open = !self.lexicon_state.pin_stay_open;
                cx.notify();
            }
            PopoverActionKind::LexiconOpenSettings => {
                self.settings_tab = SettingsTab::Lexicon;
                self.switch_view(ActiveView::Settings, window, cx);
            }
            PopoverActionKind::OpenClipboard => {
                self.switch_view(ActiveView::Clipboard, window, cx);
            }
            PopoverActionKind::ToggleSettings => {
                let next = if self.active_view == ActiveView::Settings {
                    ActiveView::Launcher
                } else {
                    ActiveView::Settings
                };
                self.switch_view(next, window, cx);
            }
            PopoverActionKind::ToggleBlur => {
                self.toggle_blur_to_hide(cx);
                self.sync_window_height(window, cx);
            }
            PopoverActionKind::ToggleTheme => {
                self.toggle_theme(cx);
                self.sync_window_height(window, cx);
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(action_id) = self.recording_action_id.clone() {
            if event.keystroke.key == "escape" {
                self.recording_action_id = None;
                self.status_hint = Some("已取消录制，保留原快捷键".into());
                cx.notify();
                return;
            }
            if let Some(spec) = keystroke_to_hotkey_spec(&event.keystroke) {
                self.apply_recorded_hotkey(&action_id, spec, cx);
            } else {
                self.status_hint = Some("请至少包含 1 个修饰键（Ctrl/Alt/Shift）+ 实体键".into());
                cx.notify();
            }
            return;
        }

        if self.marked_range.is_some()
            || self.settings_draft_marked_range.is_some()
            || (self.active_view == ActiveView::Lexicon && self.lexicon_is_composing())
        {
            return;
        }
        self.reset_caret_blink();

        let cmd_mod = if cfg!(target_os = "macos") {
            event.keystroke.modifiers.platform
        } else {
            event.keystroke.modifiers.control
        };

        // Ctrl+Shift+V / ⌘⇧V 快速切换剪贴板历史子视图
        if cmd_mod && event.keystroke.modifiers.shift && event.keystroke.key.eq_ignore_ascii_case("v")
        {
            if self.active_view != ActiveView::Clipboard
                && !self.is_module_active("builtin.clipboard")
            {
                return;
            }
            self.action_menu_open = false;
            let next = if self.active_view == ActiveView::Clipboard {
                ActiveView::Launcher
            } else {
                ActiveView::Clipboard
            };
            self.switch_view(next, window, cx);
            return;
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("k") {
            self.action_menu_open = !self.action_menu_open;
            if self.action_menu_open {
                self.popover_epoch = self.popover_epoch.wrapping_add(1);
            }
            self.action_menu_index = 0;
            self.sync_window_height(window, cx);
            cx.notify();
            return;
        }

        if cmd_mod && event.keystroke.key == "," {
            self.action_menu_open = false;
            let next = if self.active_view == ActiveView::Settings {
                ActiveView::Launcher
            } else {
                ActiveView::Settings
            };
            self.switch_view(next, window, cx);
            return;
        }

        if self.action_menu_open {
            let items = self.current_popover_actions();
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.action_menu_open = false;
                    self.sync_window_height(window, cx);
                    cx.notify();
                }
                "down" => {
                    if !items.is_empty() {
                        self.action_menu_index = (self.action_menu_index + 1) % items.len();
                        cx.notify();
                    }
                }
                "up" => {
                    if !items.is_empty() {
                        self.action_menu_index =
                            (self.action_menu_index + items.len() - 1) % items.len();
                        cx.notify();
                    }
                }
                "enter" => {
                    if let Some(item) = items.get(self.action_menu_index) {
                        let kind = item.kind.clone();
                        self.run_popover_action(kind, window, cx);
                    }
                }
                _ => {}
            }
            return;
        }

        // 剪贴板子视图快捷钉图（⌘P / Ctrl+P 将选中图片直接置顶钉到桌面）
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && cmd_mod
            && event.keystroke.key.eq_ignore_ascii_case("p")
        {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                && rec.kind == ClipboardKind::Image
                && let Some(path) = rec.image_path
            {
                self.pin_clipboard_image(&path, window, cx);
            }
            return;
        }

        // 剪贴板子视图快捷转换色值（⌘R / Ctrl+R 一键互转 HEX/RGB 并回贴隐藏）
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && cmd_mod
            && event.keystroke.key.eq_ignore_ascii_case("r")
        {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected)
                && rec.kind == ClipboardKind::Color
                && let Some((_, converted)) = parse_and_convert_color(&rec.content)
            {
                self.perform_auto_paste(converted, cx);
            }
            return;
        }

        // 剪贴板子视图数字快捷回贴：
        // - 筛选框为空时直接按 1~9，或任意时候按 ⌘1~9 / Ctrl+1~9，立刻回贴对应条目并自动隐藏主窗。
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && (self.query.is_empty() || cmd_mod)
            && event.keystroke.key.len() == 1
        {
            let b = event.keystroke.key.as_bytes()[0];
            if (b'1'..=b'9').contains(&b) {
                let idx = (b - b'1') as usize;
                if idx < self.clipboard_records.len() {
                    self.clipboard_selected = idx;
                    self.empty_subview_return_presses = 0;
                    self.auto_paste_selected_clipboard(window, cx);
                }
                return;
            }
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("a") {
            if self.active_view == ActiveView::Settings && self.active_lexicon_field.is_some() {
                let non_empty = self
                    .active_settings_draft_text()
                    .is_some_and(|s| !s.is_empty());
                self.lexicon_input_select_all = non_empty;
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if !self.is_settings_draft_active()
                && self.snippet_draft.is_none()
                && self.active_view != ActiveView::Scratchpad
                && self.active_view != ActiveView::Lexicon
            {
                self.query_select_all = !self.query.is_empty();
                window.notify_text_input_changed(&self.focus_handle);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("c") {
            if self.active_view == ActiveView::Settings {
                if let Some(field) = self.active_lexicon_field
                    && field != LexiconDirectField::ApiKey
                    && self.lexicon_input_select_all
                    && let Some(text) = self.active_settings_draft_text().map(str::to_string)
                    && !text.is_empty()
                {
                    self.runtime.clipboard.mark_self_copied(&text);
                    let _ = self.runtime.platform.copy_text(&text);
                    self.toast_success("已复制");
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            } else if !self.is_settings_draft_active()
                && self.snippet_draft.is_none()
                && self.active_view != ActiveView::Scratchpad
                && self.active_view != ActiveView::Lexicon
            {
                let copy_text = if self.query_select_all && !self.query.is_empty() {
                    Some(self.query.clone())
                } else if self.active_view == ActiveView::Launcher {
                    self.hits.get(self.selected).map(|h| h.title.clone())
                } else if self.active_view == ActiveView::Clipboard {
                    self.clipboard_records
                        .get(self.clipboard_selected)
                        .filter(|r| r.kind != ClipboardKind::Image)
                        .map(|r| r.content.clone())
                } else if self.active_view == ActiveView::OcrTranslate {
                    if !self.ocr_state.translated_text.is_empty() {
                        self.mark_ocr_copied(false, cx);
                        let text = self.ocr_state.translated_text.clone();
                        self.runtime.clipboard.mark_self_copied(&text);
                        let _ = self.runtime.platform.copy_text(&text);
                        cx.stop_propagation();
                        return;
                    } else if !self.ocr_state.source_text.is_empty() {
                        self.mark_ocr_copied(true, cx);
                        let text = self.ocr_state.source_text.clone();
                        self.runtime.clipboard.mark_self_copied(&text);
                        let _ = self.runtime.platform.copy_text(&text);
                        cx.stop_propagation();
                        return;
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(text) = copy_text {
                    self.runtime.clipboard.mark_self_copied(&text);
                    let _ = self.runtime.platform.copy_text(&text);
                    self.toast_success("已复制");
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            }
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("x") {
            if self.active_view == ActiveView::Settings {
                if let Some(field) = self.active_lexicon_field
                    && field != LexiconDirectField::ApiKey
                    && self.lexicon_input_select_all
                    && let Some(text) = self.active_settings_draft_text().map(str::to_string)
                    && !text.is_empty()
                {
                    self.runtime.clipboard.mark_self_copied(&text);
                    let _ = self.runtime.platform.copy_text(&text);
                    self.lexicon_input_select_all = false;
                    if let Some(target) = self.active_settings_draft_text_mut() {
                        target.clear();
                    }
                    self.settings_draft_marked_range = None;
                    if field == LexiconDirectField::BaseUrl {
                        self.persist_lexicon_base_url_input();
                    }
                    self.toast_success("已剪切");
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
            } else if !self.is_settings_draft_active()
                && self.snippet_draft.is_none()
                && self.active_view != ActiveView::Scratchpad
                && self.active_view != ActiveView::Lexicon
                && self.query_select_all
                && !self.query.is_empty()
            {
                let cut = std::mem::take(&mut self.query);
                self.query_select_all = false;
                self.marked_range = None;
                self.pending_confirm = None;
                self.runtime.clipboard.mark_self_copied(&cut);
                let _ = self.runtime.platform.copy_text(&cut);
                self.flash_hint("已剪切");
                window.notify_text_input_changed(&self.focus_handle);
                self.refresh();
                self.sync_window_height(window, cx);
                cx.stop_propagation();
                cx.notify();
                return;
            }
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                if self.active_view == ActiveView::Scratchpad {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    next.push_str(&text);
                    self.runtime.scratchpad.update_content(idx, next);
                    self.scratchpad_error = None;
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Snippets
                    && let Some(draft) = self.snippet_draft.as_mut()
                {
                    draft.active_text_mut().push_str(&text);
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Lexicon
                    && self.handle_lexicon_paste(&text, window, cx)
                {
                    return;
                }
                if self.active_view == ActiveView::Settings
                    && let Some(field) = self.active_lexicon_field
                {
                    let cleaned = text.trim();
                    let select_all = self.lexicon_input_select_all;
                    self.lexicon_input_select_all = false;
                    if let Some(target) = self.active_settings_draft_text_mut() {
                        if select_all {
                            target.clear();
                        }
                        target.push_str(cleaned);
                    }
                    self.settings_draft_marked_range = None;
                    match field {
                        LexiconDirectField::ApiKey => self.persist_lexicon_api_key_input(),
                        LexiconDirectField::BaseUrl => self.persist_lexicon_base_url_input(),
                        LexiconDirectField::AddModel => {}
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Settings
                    && let Some(draft) = self.lexicon_preset_draft.as_mut()
                {
                    draft.active_text_mut().push_str(text.trim());
                    self.settings_draft_marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Settings
                    && let Some(draft) = self.settings_inline_draft.as_mut()
                {
                    draft.value.push_str(text.trim());
                    self.settings_draft_marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                let clean = text.trim();
                if self.query_select_all {
                    self.query.clear();
                    self.query_select_all = false;
                }
                self.query.push_str(clean);
                self.pending_confirm = None;
                self.empty_subview_return_presses = 0;
                window.notify_text_input_changed(&self.focus_handle);
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            return;
        }

        if self.active_view == ActiveView::Scratchpad {
            match event.keystroke.key.as_str() {
                "enter" => {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    next.push('\n');
                    self.runtime.scratchpad.update_content(idx, next);
                    cx.notify();
                    return;
                }
                "backspace" => {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    if next.pop().is_some() {
                        self.runtime.scratchpad.update_content(idx, next);
                        self.scratchpad_error = None;
                        cx.notify();
                    }
                    return;
                }
                "escape" => {
                    self.switch_view(ActiveView::Launcher, window, cx);
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Snippets && self.snippet_draft.is_some() {
            match event.keystroke.key.as_str() {
                "backspace" => {
                    if let Some(d) = self.snippet_draft.as_mut() {
                        d.active_text_mut().pop();
                        cx.notify();
                    }
                    return;
                }
                "enter" => {
                    if cmd_mod {
                        self.save_snippet_draft(cx);
                    } else if let Some(d) = self.snippet_draft.as_mut() {
                        if matches!(d.active_field, crate::snippets_view::SnippetDraftField::Body) {
                            d.body.push('\n');
                        } else {
                            d.active_field = match d.active_field {
                                crate::snippets_view::SnippetDraftField::Title => {
                                    crate::snippets_view::SnippetDraftField::Trigger
                                }
                                crate::snippets_view::SnippetDraftField::Trigger => {
                                    crate::snippets_view::SnippetDraftField::Body
                                }
                                crate::snippets_view::SnippetDraftField::Body => {
                                    crate::snippets_view::SnippetDraftField::Body
                                }
                            };
                        }
                        cx.notify();
                    }
                    return;
                }
                "escape" => {
                    self.snippet_draft = None;
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Settings
            && let Some(field) = self.active_lexicon_field
        {
            match event.keystroke.key.as_str() {
                "backspace" => {
                    let select_all = self.lexicon_input_select_all;
                    self.lexicon_input_select_all = false;
                    let mut changed = false;
                    if let Some(target) = self.active_settings_draft_text_mut() {
                        if select_all {
                            if !target.is_empty() {
                                target.clear();
                                changed = true;
                            }
                        } else if target.pop().is_some() {
                            changed = true;
                        }
                    }
                    self.settings_draft_marked_range = None;
                    if changed {
                        match field {
                            LexiconDirectField::ApiKey => self.persist_lexicon_api_key_input(),
                            LexiconDirectField::BaseUrl => self.persist_lexicon_base_url_input(),
                            LexiconDirectField::AddModel => {}
                        }
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                    return;
                }
                "enter" => {
                    if field == LexiconDirectField::AddModel {
                        self.add_lexicon_model_to_active_provider(cx);
                    } else {
                        self.active_lexicon_field = None;
                        self.lexicon_input_select_all = false;
                        self.settings_draft_marked_range = None;
                        cx.notify();
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    return;
                }
                "escape" => {
                    self.active_lexicon_field = None;
                    self.lexicon_input_select_all = false;
                    self.settings_draft_marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Settings && self.settings_inline_draft.is_some() {
            match event.keystroke.key.as_str() {
                "backspace" => {
                    if let Some(d) = self.settings_inline_draft.as_mut() {
                        d.value.pop();
                        self.settings_draft_marked_range = None;
                        window.notify_text_input_changed(&self.focus_handle);
                        cx.notify();
                    }
                    return;
                }
                "enter" => {
                    self.commit_settings_inline_draft(cx);
                    window.notify_text_input_changed(&self.focus_handle);
                    return;
                }
                "escape" => {
                    self.clear_settings_draft();
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Settings && self.lexicon_preset_draft.is_some() {
            match event.keystroke.key.as_str() {
                "backspace" => {
                    if let Some(d) = self.lexicon_preset_draft.as_mut() {
                        d.active_text_mut().pop();
                        self.settings_draft_marked_range = None;
                        window.notify_text_input_changed(&self.focus_handle);
                        cx.notify();
                    }
                    return;
                }
                "tab" => {
                    if let Some(d) = self.lexicon_preset_draft.as_mut() {
                        d.cycle_field();
                        self.settings_draft_marked_range = None;
                        window.notify_text_input_changed(&self.focus_handle);
                        cx.notify();
                    }
                    return;
                }
                "enter" => {
                    if cmd_mod {
                        self.commit_lexicon_preset_draft(cx);
                        window.notify_text_input_changed(&self.focus_handle);
                    } else if let Some(d) = self.lexicon_preset_draft.as_mut() {
                        if matches!(d.active_field, PresetDraftField::Slot2) {
                            self.commit_lexicon_preset_draft(cx);
                            window.notify_text_input_changed(&self.focus_handle);
                        } else {
                            d.cycle_field();
                            self.settings_draft_marked_range = None;
                            window.notify_text_input_changed(&self.focus_handle);
                            cx.notify();
                        }
                    }
                    return;
                }
                "escape" => {
                    self.clear_settings_draft();
                    window.notify_text_input_changed(&self.focus_handle);
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Lexicon {
            if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("p") {
                self.lexicon_state.pin_stay_open = !self.lexicon_state.pin_stay_open;
                self.show_toast(
                    ToastKind::Info,
                    if self.lexicon_state.pin_stay_open {
                        "已钉住"
                    } else {
                        "已取消钉住"
                    },
                );
                cx.notify();
                return;
            }
            if self.handle_lexicon_key_down(event, window, cx) {
                return;
            }
        }

        if cmd_mod && event.keystroke.key == "backspace" && self.active_view == ActiveView::Launcher
        {
            if let Some(hit) = self.hits.get(self.selected).cloned()
                && let Some(kill_act) = Self::selected_kill_action(&hit).cloned()
            {
                self.arm_or_execute_hit_action(
                    &hit,
                    &kill_act.id,
                    &kill_act.label,
                    kill_act.requires_confirmation,
                    window,
                    cx,
                );
                return;
            }
        }

        match event.keystroke.key.as_str() {
            "down" => {
                self.query_select_all = false;
                match self.active_view {
                ActiveView::Launcher => {
                    if !self.is_expanded() {
                        self.manually_expanded = true;
                        self.selected = 0;
                        self.pending_confirm = None;
                        self.stage_epoch = self.stage_epoch.wrapping_add(1);
                        self.sync_window_height(window, cx);
                        cx.notify();
                    } else if !self.hits.is_empty() {
                        self.selected = (self.selected + 1) % self.hits.len();
                        self.pending_confirm = None;
                        self.launcher_scroll_handle.scroll_to_item(self.selected);
                        cx.notify();
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.clipboard_selected =
                            (self.clipboard_selected + 1) % self.clipboard_records.len();
                        cx.notify();
                    }
                }
                ActiveView::Snippets => {
                    if !self.snippet_items.is_empty() {
                        self.snippet_selected =
                            (self.snippet_selected + 1) % self.snippet_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Lexicon => {}
                ActiveView::Scratchpad | ActiveView::OcrTranslate | ActiveView::PeerLink | ActiveView::Settings => {}
                }
            }
            "up" => {
                self.query_select_all = false;
                match self.active_view {
                ActiveView::Launcher => {
                    if self.is_expanded() && !self.hits.is_empty() {
                        self.selected = (self.selected + self.hits.len() - 1) % self.hits.len();
                        self.pending_confirm = None;
                        self.launcher_scroll_handle.scroll_to_item(self.selected);
                        cx.notify();
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.clipboard_selected =
                            (self.clipboard_selected + self.clipboard_records.len() - 1)
                                % self.clipboard_records.len();
                        cx.notify();
                    }
                }
                ActiveView::Snippets => {
                    if !self.snippet_items.is_empty() {
                        self.snippet_selected =
                            (self.snippet_selected + self.snippet_items.len() - 1)
                                % self.snippet_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Lexicon => {}
                ActiveView::Scratchpad | ActiveView::OcrTranslate | ActiveView::PeerLink | ActiveView::Settings => {}
                }
            }
            "enter" => match self.active_view {
                ActiveView::Launcher => {
                    if self.launcher_scope == LauncherScope::Translate {
                        let txt = std::mem::take(&mut self.query);
                        self.launcher_scope = LauncherScope::All;
                        self.switch_view(ActiveView::OcrTranslate, window, cx);
                        if !txt.trim().is_empty() {
                            self.run_translate_text(txt, cx);
                        }
                    } else if !self.is_home_mode() {
                        self.run_selected(window, cx);
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.auto_paste_selected_clipboard(window, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Snippets => {
                    if let Some(item) = self.snippet_items.get(self.snippet_selected).cloned() {
                        self.expand_and_paste_snippet(&item.id, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Lexicon => {}
                ActiveView::OcrTranslate => {
                    if !self.query.trim().is_empty() {
                        let txt = std::mem::take(&mut self.query);
                        window.notify_text_input_changed(&self.focus_handle);
                        self.run_translate_text(txt, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Scratchpad | ActiveView::PeerLink | ActiveView::Settings => {
                    if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
            },
            "left" | "right" => {
                if self.query_select_all {
                    self.query_select_all = false;
                    cx.notify();
                }
            }
            "backspace" | "delete" => {
                if self.query_select_all && !self.query.is_empty() {
                    self.query.clear();
                    self.query_select_all = false;
                    self.marked_range = None;
                    self.pending_confirm = None;
                    self.empty_subview_return_presses = 0;
                    if self.active_view == ActiveView::Launcher {
                        self.manually_expanded = false;
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    self.refresh();
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.query.pop().is_some() {
                    self.pending_confirm = None;
                    self.empty_subview_return_presses = 0;
                    if self.query.is_empty() && self.active_view == ActiveView::Launcher {
                        self.manually_expanded = false;
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    self.refresh();
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.pending_confirm.is_some() {
                    self.pending_confirm = None;
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.active_view == ActiveView::Launcher
                    && self.launcher_scope != LauncherScope::All
                {
                    self.set_launcher_scope(LauncherScope::All, window, cx);
                } else if self.active_view != ActiveView::Launcher {
                    self.handle_empty_subview_return(window, cx);
                }
            }
            "escape" => {
                if self.query_select_all {
                    self.query_select_all = false;
                    cx.notify();
                } else if self.pending_confirm.is_some() {
                    self.pending_confirm = None;
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.active_view != ActiveView::Launcher {
                    if !self.query.is_empty() {
                        self.query.clear();
                        self.marked_range = None;
                        self.empty_subview_return_presses = 0;
                        window.notify_text_input_changed(&self.focus_handle);
                        self.refresh();
                        cx.notify();
                    } else {
                        self.switch_view(ActiveView::Launcher, window, cx);
                    }
                } else if !self.query.is_empty() {
                    self.query.clear();
                    self.marked_range = None;
                    self.manually_expanded = false;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.refresh();
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.launcher_scope != LauncherScope::All {
                    self.set_launcher_scope(LauncherScope::All, window, cx);
                } else if self.manually_expanded {
                    self.manually_expanded = false;
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else {
                    self.hide_window(true, window, cx);
                }
            }
            _ => {}
        }
    }

    fn handle_empty_subview_return(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_subview_return_presses = self.empty_subview_return_presses.saturating_add(1);
        if self.empty_subview_return_presses >= 2 {
            self.status_hint = None;
            self.switch_view(ActiveView::Launcher, window, cx);
        } else {
            self.status_hint = Some("再按一次返回主搜索".into());
            cx.notify();
        }
    }

    pub(crate) fn render_keycap(
        &self,
        label: impl Into<SharedString>,
        emphasized: bool,
    ) -> impl IntoElement {
        let t = self.theme;
        div()
            .min_w(px(22.0))
            .px(px(6.0))
            .h(px(20.0))
            .rounded(px(4.0))
            .bg(t.keycap_bg)
            .border_1()
            .border_color(if emphasized {
                t.selected_border
            } else {
                t.keycap_border
            })
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(t.text_primary)
            .child(label.into())
    }

    fn render_launcher_home_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let fresh = if self.is_module_active("builtin.clipboard") {
            self.runtime.clipboard.fresh_record()
        } else {
            None
        };

        let fresh_strip = fresh.map(|rec| {
            let is_image = rec.kind == ClipboardKind::Image;
            let is_json = rec.kind == ClipboardKind::Json;
            let preview_label: SharedString = if is_image {
                let src = if rec.source_app.trim().is_empty() {
                    String::new()
                } else {
                    format!(" · {}", rec.source_app.trim())
                };
                format!("刚复制图片{src}").into()
            } else {
                format!("刚复制：{}", truncate_chars(&rec.content, 26)).into()
            };

            let mut pills: Vec<gpui::AnyElement> = Vec::new();
            let make_pill = |id: (&'static str, usize), label: &'static str, icon: &'static str| {
                div()
                    .id(id)
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(t.keycap_bg)
                    .border_1()
                    .border_color(t.keycap_border)
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.selected_bg).border_color(t.selected_border))
                    .child(
                        svg()
                            .path(icon)
                            .size(px(12.0))
                            .text_color(t.accent_metallic),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.text_primary)
                            .whitespace_nowrap()
                            .child(label),
                    )
            };

            if is_image {
                if let Some(img_path) = rec.image_path.clone() {
                    if self.is_module_active("builtin.ocr_translate") {
                        let p1 = img_path.clone();
                        pills.push(
                            make_pill(("fresh-ocr", 0), "识字", "icons/sparkles.svg")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Ok(bytes) = std::fs::read(&p1) {
                                        this.switch_view(ActiveView::OcrTranslate, window, cx);
                                        this.run_ocr_on_png(bytes, false, cx);
                                    }
                                }))
                                .into_any_element(),
                        );
                        let p2 = img_path.clone();
                        pills.push(
                            make_pill(("fresh-img-tr", 1), "截图翻译", "icons/globe.svg")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Ok(bytes) = std::fs::read(&p2) {
                                        this.switch_view(ActiveView::OcrTranslate, window, cx);
                                        this.run_ocr_on_png(bytes, true, cx);
                                    }
                                }))
                                .into_any_element(),
                        );
                    }
                    if self.is_module_active("builtin.screenshot") {
                        let p3 = img_path.clone();
                        pills.push(
                            make_pill(("fresh-pin", 2), "钉图", "icons/pin.svg")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.pin_clipboard_image(&p3, window, cx);
                                }))
                                .into_any_element(),
                        );
                    }
                    if self.is_module_active("builtin.stash") {
                        let p4 = img_path;
                        pills.push(
                            make_pill(("fresh-stash-img", 3), "暂存", "icons/folder.svg")
                                .on_click(cx.listener(move |this, _, _window, cx| {
                                    this.runtime.stash.add_file(p4.clone(), None);
                                    this.expand_stash_edge(cx);
                                    this.status_hint = Some("已存入侧边暂存格".into());
                                    cx.notify();
                                }))
                                .into_any_element(),
                        );
                    }
                }
            } else {
                if self.is_module_active("builtin.scratchpad") {
                    let c1 = rec.content.clone();
                    pills.push(
                        make_pill(("fresh-sp", 0), "草稿纸", "icons/braces.svg")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.send_text_to_scratchpad(c1.clone(), false, window, cx);
                            }))
                            .into_any_element(),
                    );
                    if is_json {
                        let c_json = rec.content.clone();
                        pills.push(
                            make_pill(("fresh-json", 1), "格式化", "icons/check.svg")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.send_text_to_scratchpad(c_json.clone(), true, window, cx);
                                }))
                                .into_any_element(),
                        );
                    }
                }
                if self.is_module_active("builtin.ocr_translate") {
                    let c2 = rec.content.clone();
                    pills.push(
                        make_pill(("fresh-tr", 2), "翻译", "icons/sparkles.svg")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_view(ActiveView::OcrTranslate, window, cx);
                                this.run_translate_text(c2.clone(), cx);
                            }))
                            .into_any_element(),
                    );
                }
                if self.is_module_active("builtin.lexicon") {
                    let c_lex = rec.content.clone();
                    pills.push(
                        make_pill(("fresh-lex", 4), "反查", "icons/bookmark.svg")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.switch_view(ActiveView::Lexicon, window, cx);
                                this.lexicon_start_fresh(window, cx);
                                this.lexicon_submit_question_text(c_lex.clone(), window, cx);
                            }))
                            .into_any_element(),
                    );
                }
                if self.is_module_active("builtin.stash") {
                    let c3 = rec.content;
                    pills.push(
                        make_pill(("fresh-stash", 3), "暂存", "icons/pin.svg")
                            .on_click(cx.listener(move |this, _, _window, cx| {
                                this.runtime.stash.add_text(c3.clone(), None);
                                this.expand_stash_edge(cx);
                                this.status_hint = Some("已存入侧边暂存格".into());
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                }
            }

            div()
                .h(px(HOME_FRESH_CLIP_HEIGHT))
                .px(px(14.0))
                .border_b_1()
                .border_color(t.hairline)
                .bg(t.footer_bg)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            svg()
                                .path("icons/clipboard.svg")
                                .size(px(13.0))
                                .text_color(t.accent_metallic),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .whitespace_nowrap()
                                .child(preview_label),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .children(pills),
                )
        });

        #[derive(Clone, Copy)]
        enum HomeToolTarget {
            View(ActiveView),
            Scope(LauncherScope),
        }

        let tools: [(&'static str, &'static str, &'static str, HomeToolTarget); 8] = [
            ("builtin.clipboard", "剪贴板", "icons/clipboard.svg", HomeToolTarget::View(ActiveView::Clipboard)),
            ("builtin.scratchpad", "草稿纸", "icons/braces.svg", HomeToolTarget::View(ActiveView::Scratchpad)),
            ("builtin.snippets", "常用语", "icons/command.svg", HomeToolTarget::View(ActiveView::Snippets)),
            ("builtin.lexicon", "术语簿", "icons/bookmark.svg", HomeToolTarget::View(ActiveView::Lexicon)),
            ("builtin.ocr_translate", "识字/翻译", "icons/translate.svg", HomeToolTarget::View(ActiveView::OcrTranslate)),
            ("builtin.peer_link", "隔空传送", "icons/laptop.svg", HomeToolTarget::View(ActiveView::PeerLink)),
            ("builtin.ssh", "SSH", "icons/terminal.svg", HomeToolTarget::Scope(LauncherScope::Ssh)),
            ("builtin.proc", "进程", "icons/sliders.svg", HomeToolTarget::Scope(LauncherScope::Ports)),
        ];
        let visible_tools: Vec<_> = tools
            .into_iter()
            .filter(|(mid, _, _, _)| self.is_module_active(mid))
            .collect();

        div()
            .flex_1()
            .flex()
            .flex_col()
            .when_some(fresh_strip, |el, strip| el.child(strip))
            .child(
                div()
                    .h(px(HOME_TOOL_BAR_HEIGHT))
                    .px(px(10.0))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .children(visible_tools.into_iter().enumerate().map(|(idx, (_, label, icon, target))| {
                        div()
                            .id(("home-tool", idx))
                            .flex_1()
                            .h(px(52.0))
                            .rounded(px(8.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .justify_center()
                            .gap(px(5.0))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selected_bg))
                            .on_click(cx.listener(move |this, _, window, cx| match target {
                                HomeToolTarget::View(v) => this.switch_view(v, window, cx),
                                HomeToolTarget::Scope(sc) => {
                                    this.set_launcher_scope(sc, window, cx)
                                }
                            }))
                            .child(
                                svg()
                                    .path(icon)
                                    .size(px(16.0))
                                    .text_color(t.accent_metallic),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.text_muted)
                                    .whitespace_nowrap()
                                    .child(label),
                            )
                    })),
            )
    }

    fn render_launcher_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        if self.is_home_mode() {
            return self.render_launcher_home_stage(cx).into_any_element();
        }
        if self.launcher_scope == LauncherScope::Translate {
            let preview_text: SharedString = if self.query.trim().is_empty() {
                "输入中文或外文后按回车，调用本地翻译模型离线推理".into()
            } else {
                format!("按回车本地翻译：{}", truncate_chars(&self.query, 40)).into()
            };
            return div()
                .flex_1()
                .px(px(16.0))
                .py(px(18.0))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .child(
                            svg()
                                .path("icons/sparkles.svg")
                                .size(px(18.0))
                                .text_color(t.accent_metallic),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(t.text_primary)
                                .child(preview_text),
                        ),
                )
                .child(self.render_keycap("↵", true))
                .into_any_element();
        }
        if self.launcher_scope == LauncherScope::Ports {
            return self.render_proc_stage(cx);
        }
        let is_light = matches!(t.mode, ThemeMode::AnodizedSilver);
        let mono_font: SharedString = if cfg!(target_os = "macos") {
            "Menlo".into()
        } else {
            "Consolas".into()
        };

        if self.hits.is_empty() {
            let hint = match self.launcher_scope {
                LauncherScope::Ssh => "未找到匹配的 SSH 主机 · 退格或 Esc 返回总览",
                LauncherScope::Ports => "未找到匹配的进程 · 可切换「全部」或退格返回总览",
                LauncherScope::Translate => "输入文本…",
                LauncherScope::All => "未找到匹配项 · 可输入应用名、算式、:端口、ssh 或 > 命令",
            };
            return div()
                .flex_1()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .px(px(16.0))
                        .py(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child(hint),
                )
                .into_any_element();
        }

        let has_calc_hero = self
            .hits
            .first()
            .is_some_and(|h| h.module_id == "builtin.calculator");
        let grouped = self.launcher_scope == LauncherScope::All
            && !is_explicit_prefix_query(&self.query);

        let mut rows: Vec<gpui::AnyElement> = Vec::new();
        let mut last_group: Option<u8> = None;

        let row_hover_bg = if is_light {
            gpui::rgba(0xffffff78)
        } else {
            gpui::rgba(0xebf0f80a)
        };
        let row_h = px(self.advanced_ui.row_height_px.max(38) as f32);

        for (idx, hit) in self.hits.iter().enumerate() {
            let is_sel = idx == self.selected;
            let is_row_confirming = is_sel
                && self
                    .pending_confirm
                    .as_ref()
                    .is_some_and(|p| p.module_id == hit.module_id);
            let bg = if is_sel {
                t.selected_bg
            } else {
                gpui::rgba(0x00000000)
            };
            let border = if is_row_confirming {
                if is_light {
                    gpui::rgba(0xb91c1c36)
                } else {
                    gpui::rgba(0xfca5a53d)
                }
            } else if is_sel {
                if is_light {
                    t.keycap_border
                } else {
                    t.selected_border
                }
            } else {
                gpui::rgba(0x00000000)
            };

            if has_calc_hero && idx == 0 {
                let value_text: SharedString = hit.title.clone().into();
                let meta_text: SharedString =
                    truncate_chars(hit.meta.as_deref().unwrap_or("本地计算"), 48).into();
                let is_fx = meta_text.contains("汇率") || meta_text.contains("实时") || meta_text.contains("离线");
                rows.push(
                    div()
                        .id(("hit-row", idx))
                        .flex_shrink_0()
                        .h(px(CALC_HERO_HEIGHT))
                        .mb(px(6.0))
                        .px(px(14.0))
                        .rounded(px(9.0))
                        .bg(if is_sel { t.selected_bg } else { t.elevated_bg })
                        .border_1()
                        .border_color(if is_sel {
                            t.selected_border
                        } else {
                            t.hairline
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected = idx;
                            this.run_selected(window, cx);
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(t.text_muted)
                                                .whitespace_nowrap()
                                                .child(meta_text),
                                        )
                                        .when(is_fx, |el| {
                                            el.child(
                                                div()
                                                    .w(px(5.0))
                                                    .h(px(5.0))
                                                    .rounded_full()
                                                    .bg(t.signal_ok),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(21.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(value_text),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .child("复制"),
                                )
                                .child(self.render_keycap("↵", true)),
                        )
                        .into_any_element(),
                );
                continue;
            }

            if grouped {
                let g = hit_group_kind(hit);
                if last_group != Some(g) {
                    last_group = Some(g);
                    let group_label = match g {
                        1 => "应用与目录",
                        2 => "书签",
                        _ => "内置工具与常用语",
                    };
                    rows.push(
                        div()
                            .flex_shrink_0()
                            .h(px(GROUP_HEADER_HEIGHT))
                            .px(px(12.0))
                            .flex()
                            .items_end()
                            .pb(px(3.0))
                            .text_size(px(10.5))
                            .text_color(t.text_muted)
                            .child(group_label)
                            .into_any_element(),
                    );
                }
            }

            if hit.module_id == "builtin.proc" {
                let parsed = parse_proc_row(hit);
                let icon_path = resolve_icon_path(&hit.icon);
                let name_text: SharedString = truncate_chars(&parsed.name, 34).into();
                let runtime_chip_bg = if is_sel {
                    if is_light {
                        t.window_bg
                    } else {
                        t.keycap_bg
                    }
                } else if is_light {
                    gpui::rgba(0x1e293b0b)
                } else {
                    gpui::rgba(0xebf0f80d)
                };
                let mem_text: SharedString = parsed.memory.unwrap_or_default().into();
                let pid_text: SharedString = parsed.pid.unwrap_or_default().into();
                let is_heavy_mem = parsed.is_heavy_mem;

                rows.push(
                    div()
                        .id(("hit-row", idx))
                        .relative()
                        .flex_shrink_0()
                        .h(row_h)
                        .pl(px(13.0))
                        .pr(px(11.0))
                        .rounded(px(7.0))
                        .bg(bg)
                        .border_1()
                        .border_color(border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .overflow_hidden()
                        .cursor_pointer()
                        .when(!is_sel, |el| el.hover(move |s| s.bg(row_hover_bg)))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if this.selected == idx {
                                this.run_selected(window, cx);
                            } else {
                                this.selected = idx;
                                this.pending_confirm = None;
                                cx.notify();
                            }
                        }))
                        .when(is_sel, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .left(px(4.0))
                                    .w(px(2.5))
                                    .h(px(15.0))
                                    .rounded(px(1.5))
                                    .bg(if is_row_confirming {
                                        t.signal_err
                                    } else {
                                        t.accent_metallic
                                    }),
                            )
                        })
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(9.0))
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .flex_shrink_0()
                                        .size(px(15.5))
                                        .text_color(if is_sel {
                                            t.accent_metallic
                                        } else {
                                            t.text_muted
                                        }),
                                )
                                .child(if let Some(port_str) = parsed.port {
                                    let p_txt: SharedString = port_str.into();
                                    div()
                                        .w(px(58.0))
                                        .flex_shrink_0()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.5))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(p_txt)
                                } else {
                                    div()
                                        .w(px(58.0))
                                        .flex_shrink_0()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.0))
                                        .text_color(t.text_muted)
                                        .opacity(0.42)
                                        .child("—")
                                }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .text_size(px(13.0))
                                        .font_weight(if is_sel {
                                            gpui::FontWeight::MEDIUM
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(name_text),
                                )
                                .when_some(parsed.runtime, |el, rt| {
                                    let rt_txt: SharedString = truncate_chars(&rt, 18).into();
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .h(px(18.0))
                                            .px(px(5.5))
                                            .rounded(px(4.0))
                                            .bg(runtime_chip_bg)
                                            .flex()
                                            .items_center()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .whitespace_nowrap()
                                            .child(rt_txt),
                                    )
                                })
                                .when_some(parsed.extra_ports, |el, extra| {
                                    let ex_txt: SharedString = extra.into();
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .whitespace_nowrap()
                                            .child(ex_txt),
                                    )
                                })
                                .when(parsed.is_orphan, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .h(px(18.0))
                                            .px(px(5.0))
                                            .rounded(px(4.0))
                                            .border_1()
                                            .border_color(t.keycap_border)
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.0))
                                            .text_color(t.text_primary)
                                            .child("孤儿"),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .font_family(mono_font.clone())
                                .child(
                                    div()
                                        .w(px(64.0))
                                        .flex()
                                        .justify_end()
                                        .text_size(px(11.5))
                                        .font_weight(if is_heavy_mem {
                                            gpui::FontWeight::MEDIUM
                                        } else {
                                            gpui::FontWeight::NORMAL
                                        })
                                        .text_color(if is_heavy_mem {
                                            t.text_primary
                                        } else {
                                            t.text_muted
                                        })
                                        .whitespace_nowrap()
                                        .child(mem_text),
                                )
                                .child(
                                    div()
                                        .w(px(70.0))
                                        .flex()
                                        .justify_end()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .opacity(0.82)
                                        .whitespace_nowrap()
                                        .child(pid_text),
                                ),
                        )
                        .into_any_element(),
                );
                continue;
            }

            let icon_path = resolve_icon_path(&hit.icon);
            let icon_image = hit.icon_image.clone();
            let title: SharedString = truncate_chars(&hit.title, 44).into();
            let meta: SharedString = hit
                .meta
                .as_deref()
                .map(|m| truncate_chars(m, 38))
                .unwrap_or_default()
                .into();
            let signal_color = match hit.signal {
                RowSignal::Ok => Some(t.signal_ok),
                RowSignal::Err => Some(t.signal_err),
                RowSignal::Warn => Some(t.accent_metallic),
                RowSignal::None => None,
            };

            rows.push(
                div()
                    .id(("hit-row", idx))
                    .flex_shrink_0()
                    .h(row_h)
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_sel, |el| el.hover(move |s| s.bg(row_hover_bg)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.selected = idx;
                        this.run_selected(window, cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(if let Some(png_path) = icon_image {
                                img(png_path)
                                    .flex_shrink_0()
                                    .size(px(20.0))
                                    .rounded(px(4.0))
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element()
                            } else {
                                svg()
                                    .path(icon_path)
                                    .flex_shrink_0()
                                    .size(px(18.0))
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    })
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_sm()
                                    .text_color(t.text_primary)
                                    .whitespace_nowrap()
                                    .child(title),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .max_w(px(260.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when_some(signal_color, |el, col| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .w(px(5.0))
                                        .h(px(5.0))
                                        .rounded_full()
                                        .bg(col),
                                )
                            })
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(t.text_muted)
                                    .whitespace_nowrap()
                                    .child(meta),
                            ),
                    )
                    .into_any_element(),
            );
        }

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_1()
                    .px(px(8.0))
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .overflow_hidden()
                    .children(rows),
            )
            .into_any_element()
    }
}

impl EntityInputHandler for NookimWindow {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        if self.active_view == ActiveView::Lexicon
            && let Some((adj, txt)) = self.lexicon_text_for_range(range_utf16.clone())
        {
            *adjusted_range = Some(adj);
            return Some(txt);
        }
        if let Some(text) = self.active_settings_draft_text() {
            let start = utf16_to_utf8(text, range_utf16.start);
            let end = utf16_to_utf8(text, range_utf16.end);
            let lo = start.min(end);
            let hi = start.max(end);
            *adjusted_range = Some(utf8_to_utf16(text, lo)..utf8_to_utf16(text, hi));
            return Some(text[lo..hi].to_string());
        }
        let start = utf16_to_utf8(&self.query, range_utf16.start);
        let end = utf16_to_utf8(&self.query, range_utf16.end);
        let lo = start.min(end);
        let hi = start.max(end);
        *adjusted_range = Some(utf8_to_utf16(&self.query, lo)..utf8_to_utf16(&self.query, hi));
        Some(self.query[lo..hi].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        if self.active_view == ActiveView::Lexicon
            && let Some(range) = self.lexicon_selected_utf16()
        {
            return Some(UTF16Selection {
                range,
                reversed: false,
            });
        }
        if let Some(text) = self.active_settings_draft_text() {
            let end = utf8_to_utf16(text, text.len());
            let start = if self.active_lexicon_field.is_some() && self.lexicon_input_select_all {
                0
            } else {
                end
            };
            return Some(UTF16Selection {
                range: start..end,
                reversed: false,
            });
        }
        let end = utf8_to_utf16(&self.query, self.query.len());
        let start = if self.query_select_all && !self.query.is_empty() {
            0
        } else {
            end
        };
        Some(UTF16Selection {
            range: start..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        if self.active_view == ActiveView::Lexicon
            && let Some(range) = self.lexicon_marked_utf16()
        {
            return Some(range);
        }
        if let Some(text) = self.active_settings_draft_text() {
            return self.settings_draft_marked_range.as_ref().map(|r| {
                let s = clamp_char_boundary(text, r.start);
                let e = clamp_char_boundary(text, r.end).max(s);
                utf8_to_utf16(text, s)..utf8_to_utf16(text, e)
            });
        }
        self.marked_range.as_ref().map(|r| {
            let s = utf8_to_utf16(&self.query, r.start.min(self.query.len()));
            let e = utf8_to_utf16(&self.query, r.end.min(self.query.len()));
            s..e
        })
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.reset_caret_blink();
        if self.active_view == ActiveView::Lexicon && self.lexicon_unmark_text() {
            cx.notify();
            return;
        }
        if self.is_settings_draft_active() {
            self.settings_draft_marked_range = None;
            cx.notify();
            return;
        }
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_menu_open || self.recording_action_id.is_some() {
            return;
        }
        self.reset_caret_blink();
        if self.active_view == ActiveView::Scratchpad {
            if !text.is_empty() {
                let st = self.runtime.scratchpad.state();
                let idx = st.active_index;
                let mut next = st
                    .tabs
                    .get(idx)
                    .map(|t| t.content.clone())
                    .unwrap_or_default();
                next.push_str(text);
                self.runtime.scratchpad.update_content(idx, next);
                self.scratchpad_error = None;
                self.marked_range = None;
                cx.notify();
            }
            return;
        }
        if self.active_view == ActiveView::Lexicon
            && self.handle_lexicon_replace_text(range_utf16.clone(), text, window, cx)
        {
            return;
        }
        if self.active_view == ActiveView::Snippets
            && let Some(draft) = self.snippet_draft.as_mut()
        {
            if !text.is_empty() {
                draft.active_text_mut().push_str(text);
                self.marked_range = None;
                cx.notify();
            }
            return;
        }
        if self.is_settings_draft_active() {
            let prev_marked = self.settings_draft_marked_range.take();
            let direct_field = self.active_lexicon_field;
            let select_all = direct_field.is_some() && self.lexicon_input_select_all;
            if select_all {
                self.lexicon_input_select_all = false;
            }
            if let Some(target_str) = self.active_settings_draft_text_mut() {
                if select_all {
                    target_str.clear();
                    target_str.push_str(text);
                } else {
                    let target_utf8 = match range_utf16 {
                        Some(r) => {
                            let s = utf16_to_utf8(target_str, r.start);
                            let e = utf16_to_utf8(target_str, r.end);
                            s.min(e)..s.max(e)
                        }
                        None => prev_marked.unwrap_or(target_str.len()..target_str.len()),
                    };
                    let lo = clamp_char_boundary(target_str, target_utf8.start);
                    let hi = clamp_char_boundary(target_str, target_utf8.end).max(lo);
                    target_str.replace_range(lo..hi, text);
                }
            }
            if let Some(field) = direct_field {
                match field {
                    LexiconDirectField::ApiKey => self.persist_lexicon_api_key_input(),
                    LexiconDirectField::BaseUrl => self.persist_lexicon_base_url_input(),
                    LexiconDirectField::AddModel => {}
                }
            }
            self.marked_range = None;
            cx.notify();
            return;
        }
        // 剪贴板子视图为空态时，单按 1~9 由快捷编号选中接管，不写入筛选输入框
        if self.active_view == ActiveView::Clipboard
            && self.query.is_empty()
            && text.len() == 1
            && matches!(text.as_bytes()[0], b'1'..=b'9')
        {
            return;
        }
        let target_utf8 = if self.query_select_all {
            self.query_select_all = false;
            0..self.query.len()
        } else {
            match range_utf16 {
                Some(r) => {
                    let s = utf16_to_utf8(&self.query, r.start);
                    let e = utf16_to_utf8(&self.query, r.end);
                    s.min(e)..s.max(e)
                }
                None => self
                    .marked_range
                    .clone()
                    .unwrap_or(self.query.len()..self.query.len()),
            }
        };

        let clamped_start = clamp_char_boundary(&self.query, target_utf8.start);
        let clamped_end = clamp_char_boundary(&self.query, target_utf8.end).max(clamped_start);
        let was_expanded = self.is_expanded();
        self.query.replace_range(clamped_start..clamped_end, text);
        self.marked_range = None;
        self.empty_subview_return_presses = 0;
        if self.active_view == ActiveView::Launcher
            && self.launcher_scope == LauncherScope::All
            && let Some(next_scope) = parse_scope_transition(&self.query)
            && self.is_scope_module_active(next_scope)
        {
            self.launcher_scope = next_scope;
            if next_scope == LauncherScope::Ports {
                self.proc_filter_tab = ProcFilterTab::Listening;
            }
            self.query.clear();
            self.query_select_all = false;
            self.pending_confirm = None;
            self.status_hint = None;
            self.status_hint_expires_at = None;
            window.notify_text_input_changed(&self.focus_handle);
        } else {
            self.pending_confirm = None;
        }
        if self.query.is_empty() && self.active_view == ActiveView::Launcher {
            self.manually_expanded = false;
        }
        if !was_expanded && self.is_expanded() {
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
        }
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_menu_open || self.recording_action_id.is_some() {
            return;
        }
        self.reset_caret_blink();
        if self.active_view == ActiveView::Scratchpad {
            if !new_text.is_empty() {
                let st = self.runtime.scratchpad.state();
                let idx = st.active_index;
                let mut next = st
                    .tabs
                    .get(idx)
                    .map(|t| t.content.clone())
                    .unwrap_or_default();
                next.push_str(new_text);
                self.runtime.scratchpad.update_content(idx, next);
                self.scratchpad_error = None;
                cx.notify();
            }
            return;
        }
        if self.active_view == ActiveView::Snippets
            && let Some(draft) = self.snippet_draft.as_mut()
        {
            if !new_text.is_empty() {
                draft.active_text_mut().push_str(new_text);
                cx.notify();
            }
            return;
        }
        if self.active_view == ActiveView::Lexicon
            && self.handle_lexicon_replace_and_mark(range_utf16.clone(), new_text, cx)
        {
            return;
        }
        if self.is_settings_draft_active() {
            let prev_marked = self.settings_draft_marked_range.take();
            let select_all = self.active_lexicon_field.is_some() && self.lexicon_input_select_all;
            if select_all {
                self.lexicon_input_select_all = false;
            }
            let next_marked = if let Some(target_str) = self.active_settings_draft_text_mut() {
                if select_all {
                    target_str.clear();
                    target_str.push_str(new_text);
                    if new_text.is_empty() {
                        None
                    } else {
                        Some(0..new_text.len())
                    }
                } else {
                    let target_utf8 = match range_utf16 {
                        Some(r) => {
                            let s = utf16_to_utf8(target_str, r.start);
                            let e = utf16_to_utf8(target_str, r.end);
                            s.min(e)..s.max(e)
                        }
                        None => prev_marked.unwrap_or(target_str.len()..target_str.len()),
                    };
                    let lo = clamp_char_boundary(target_str, target_utf8.start);
                    let hi = clamp_char_boundary(target_str, target_utf8.end).max(lo);
                    target_str.replace_range(lo..hi, new_text);
                    if new_text.is_empty() {
                        None
                    } else {
                        Some(lo..(lo + new_text.len()))
                    }
                }
            } else {
                None
            };
            self.settings_draft_marked_range = next_marked;
            self.marked_range = None;
            cx.notify();
            return;
        }
        // 剪贴板子视图为空态时，单按 1~9 由快捷编号选中接管，不写入筛选输入框
        if self.active_view == ActiveView::Clipboard
            && self.query.is_empty()
            && new_text.len() == 1
            && matches!(new_text.as_bytes()[0], b'1'..=b'9')
        {
            return;
        }
        let target_utf8 = if self.query_select_all {
            self.query_select_all = false;
            0..self.query.len()
        } else {
            match range_utf16 {
                Some(r) => {
                    let s = utf16_to_utf8(&self.query, r.start);
                    let e = utf16_to_utf8(&self.query, r.end);
                    s.min(e)..s.max(e)
                }
                None => self
                    .marked_range
                    .clone()
                    .unwrap_or(self.query.len()..self.query.len()),
            }
        };

        let clamped_start = clamp_char_boundary(&self.query, target_utf8.start);
        let clamped_end = clamp_char_boundary(&self.query, target_utf8.end).max(clamped_start);
        let was_expanded = self.is_expanded();
        self.query
            .replace_range(clamped_start..clamped_end, new_text);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(clamped_start..(clamped_start + new_text.len()));
        }
        self.empty_subview_return_presses = 0;
        if self.query.is_empty() && self.active_view == ActiveView::Launcher {
            self.manually_expanded = false;
        }
        if !was_expanded && self.is_expanded() {
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
        }
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let base = if self.input_bounds.size.width > px(0.0) {
            self.input_bounds
        } else {
            element_bounds
        };
        Some(Bounds {
            origin: Point::new(base.origin.x + px(4.0), base.origin.y + px(8.0)),
            size: size(px(120.0), px(24.0)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        if let Some(text) = self.active_settings_draft_text() {
            return Some(utf8_to_utf16(text, text.len()));
        }
        Some(utf8_to_utf16(&self.query, self.query.len()))
    }
}

impl Render for NookimWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let is_macos = cfg!(target_os = "macos");
        let font_family: SharedString = self
            .advanced_ui
            .font_family
            .clone()
            .unwrap_or_else(|| {
                if is_macos {
                    ".SystemUIFont".into()
                } else {
                    "Microsoft YaHei UI".into()
                }
            })
            .into();
        let mod_cap = if is_macos { "⌘" } else { "Ctrl" };

        let expanded = self.is_expanded();
        let has_query = !self.query.is_empty();
        let footer_status: SharedString = self
            .status_hint
            .clone()
            .unwrap_or_else(|| match self.active_view {
                ActiveView::Clipboard => format!("{} 条", self.clipboard_records.len()),
                ActiveView::Scratchpad => "纯本地草稿".into(),
                ActiveView::Snippets => format!("{} 条", self.snippet_items.len()),
                ActiveView::Lexicon => String::new(),
                ActiveView::OcrTranslate => String::new(),
                ActiveView::PeerLink => "局域网 / 点对点".into(),
                ActiveView::Settings => "Esc 返回".into(),
                ActiveView::Launcher => String::new(),
            })
            .into();

        let secondary_kill_hint = if self.active_view == ActiveView::Launcher {
            self.hits.get(self.selected).and_then(|h| {
                if h.primary_action.id.starts_with("kill_tree::") {
                    None
                } else {
                    h.secondary_actions
                        .iter()
                        .find(|a| a.id.starts_with("kill_tree::"))
                        .map(|_| if cfg!(target_os = "macos") { "⌘⌫" } else { "Ctrl+⌫" })
                }
            })
        } else {
            None
        };

        let (primary_label, primary_icon): (SharedString, &'static str) = match self.active_view {
            ActiveView::Clipboard => ("回贴".into(), "icons/copy.svg"),
            ActiveView::Lexicon => ("回贴 / 反查".into(), "icons/bookmark.svg"),
            _ => self
                .hits
                .get(self.selected)
                .map(|h| {
                    (
                        h.primary_action.label.clone().into(),
                        resolve_icon_path(&h.primary_action.icon),
                    )
                })
                .unwrap_or_else(|| ("打开".into(), "icons/external-link.svg")),
        };

        let (committed_prefix, marked_slice, committed_suffix) =
            if let Some(r) = &self.marked_range {
                let s = r.start.min(self.query.len());
                let e = r.end.min(self.query.len()).max(s);
                (
                    self.query[..s].to_string(),
                    Some(self.query[s..e].to_string()),
                    self.query[e..].to_string(),
                )
            } else {
                (self.query.clone(), None, String::new())
            };

        let view_entity = cx.entity().clone();
        let focus_handle = self.focus_handle.clone();

        let ime_hook = canvas(
            move |bounds, _window, cx| {
                view_entity.update(cx, |this, _| {
                    this.input_bounds = bounds;
                });
                bounds
            },
            {
                let view_entity = cx.entity().clone();
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &focus_handle,
                        ElementInputHandler::new(bounds, view_entity),
                        cx,
                    );
                }
            },
        )
        .absolute()
        .inset_0();

        let popover_actions = if self.action_menu_open {
            self.current_popover_actions()
        } else {
            Vec::new()
        };

        let placeholder = if self.recording_action_id.is_some() {
            "请按下组合键…"
        } else {
            match self.active_view {
                ActiveView::Settings => "搜索设置…",
                ActiveView::Clipboard => "筛选剪贴板…",
                ActiveView::Scratchpad => "草稿纸（直接输入编辑正文）",
                ActiveView::Snippets => "筛选常用语…",
                ActiveView::Lexicon => "筛选词库，或输入现象描述回车反查…",
                ActiveView::OcrTranslate => "输入文本…",
                ActiveView::PeerLink => "隔空传送与互联",
                ActiveView::Launcher => self.launcher_scope.placeholder(),
            }
        };

        let show_footer = self.show_footer();
        let active_scope = if self.active_view == ActiveView::Launcher {
            self.launcher_scope
        } else {
            LauncherScope::All
        };
        let is_scoped = active_scope != LauncherScope::All;

        let ambient_right: Option<SharedString> = if self.active_view == ActiveView::Launcher
            && !is_scoped
            && !has_query
            && self.recording_action_id.is_none()
        {
                let temp = self.ambient_temp.lock().ok().and_then(|g| g.clone());
                let text = match (self.ambient_clock.is_empty(), temp) {
                    (false, Some(t_str)) => format!("{} · {}", self.ambient_clock, t_str),
                    (false, None) => self.ambient_clock.clone(),
                    (true, Some(t_str)) => t_str,
                    (true, None) => String::new(),
                };
                if text.is_empty() {
                    None
                } else {
                    Some(text.into())
                }
            } else {
                None
            };

        let target_card_height = self.desired_window_height();
        let stage_epoch = self.stage_epoch;
        let popover_epoch = self.popover_epoch;
        let show_epoch = self.show_epoch;
        let hide_epoch = self.hide_epoch;
        let is_hiding = self.is_hiding;
        let is_subview = self.active_view != ActiveView::Launcher;

        let show_top_caret = !self.is_settings_draft_active()
            && !matches!(
                self.active_view,
                ActiveView::Scratchpad | ActiveView::PeerLink
            );
        let is_lexicon_view = self.active_view == ActiveView::Lexicon;
        let card = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .when(!is_macos, |el| {
                el.rounded(px(self.advanced_ui.corner_radius_px as f32))
                    .border_1()
                    .border_color(t.window_border)
            })
            .overflow_hidden()
            .bg(t.window_bg)
            .text_color(t.text_primary)
            // BAND 1: 术语簿使用专属 48px 顶栏（词库页复用 self.query 搜索），其余视图显示通用 54px 顶栏
            .child(if is_lexicon_view {
                div().absolute().inset_0().child(ime_hook).into_any_element()
            } else {
                div()
                    .h(px(COLLAPSED_HEIGHT))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .when(
                        expanded && self.active_view != ActiveView::OcrTranslate,
                        |bar| bar.border_b_1().border_color(t.hairline),
                    )
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(if is_subview {
                        div()
                            .id("btn-back")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(t.keycap_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_view(ActiveView::Launcher, window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/arrow-left.svg")
                                    .size(px(15.0))
                                    .text_color(t.text_primary),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("brand/mark.svg")
                                    .size(px(19.0))
                                    .text_color(t.accent_metallic),
                            )
                            .into_any_element()
                    })
                    .when(is_scoped, |bar| {
                        bar.child(
                            div()
                                .id("launcher-scope-pill")
                                .flex_shrink_0()
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.selected_border)
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.set_launcher_scope(LauncherScope::All, window, cx);
                                }))
                                .child(
                                    svg()
                                        .path(active_scope.icon_path())
                                        .size(px(12.0))
                                        .text_color(t.accent_metallic),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(active_scope.label()),
                                )
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(11.0))
                                        .text_color(t.text_muted),
                                ),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(ime_hook)
                            .child(if has_query {
                                let select_all = self.query_select_all && marked_slice.is_none();
                                div()
                                    .flex()
                                    .items_center()
                                    .text_size(px(15.0))
                                    .text_color(t.text_primary)
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .when(select_all, |el| {
                                                el.bg(t.selected_bg)
                                                    .rounded(px(3.0))
                                                    .px(px(2.0))
                                            })
                                            .child(SharedString::from(committed_prefix))
                                            .when_some(marked_slice, |el, marked| {
                                                el.child(
                                                    div()
                                                        .border_b_1()
                                                        .border_color(t.accent_metallic)
                                                        .text_color(t.accent_metallic)
                                                        .child(SharedString::from(marked)),
                                                )
                                            })
                                            .child(SharedString::from(committed_suffix)),
                                    )
                                    .when(show_top_caret && !select_all, |el| {
                                        el.child(
                                            div()
                                                .ml(px(1.5))
                                                .w(px(1.5))
                                                .h(px(18.0))
                                                .bg(t.accent_metallic),
                                        )
                                    })
                            } else {
                                div()
                                    .flex()
                                    .items_center()
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .text_color(t.text_muted)
                                            .child(placeholder),
                                    )
                            }),
                    )
                    .when_some(ambient_right, |bar, info| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .text_color(t.text_muted)
                                .child(info),
                        )
                    })
                    .when(has_query && self.active_view == ActiveView::OcrTranslate, |bar| {
                        bar.child(
                            div()
                                .id("btn-ocr-submit")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let txt = std::mem::take(&mut this.query);
                                    this.query_select_all = false;
                                    this.marked_range = None;
                                    window.notify_text_input_changed(&this.focus_handle);
                                    if !txt.trim().is_empty() {
                                        this.run_translate_text(txt, cx);
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/enter.svg")
                                        .size(px(13.0))
                                        .text_color(t.accent_metallic),
                                ),
                        )
                    })
                    .when(has_query, |bar| {
                        bar.child(
                            div()
                                .id("btn-clear")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.query.clear();
                                    this.query_select_all = false;
                                    this.marked_range = None;
                                    this.empty_subview_return_presses = 0;
                                    if this.active_view == ActiveView::Launcher {
                                        this.manually_expanded = false;
                                    }
                                    window.notify_text_input_changed(&this.focus_handle);
                                    this.refresh();
                                    this.sync_window_height(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(14.0))
                                        .text_color(t.text_muted),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("top-btn-settings")
                            .flex_shrink_0()
                            .w(px(28.0))
                            .h(px(28.0))
                            .rounded(px(6.0))
                            .bg(if self.active_view == ActiveView::Settings {
                                t.selected_bg
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .border_1()
                            .border_color(if self.active_view == ActiveView::Settings {
                                t.selected_border
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selected_bg))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.action_menu_open = false;
                                let next = if this.active_view == ActiveView::Settings {
                                    ActiveView::Launcher
                                } else {
                                    ActiveView::Settings
                                };
                                this.switch_view(next, window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/settings.svg")
                                    .size(px(15.0))
                                    .text_color(if self.active_view == ActiveView::Settings {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    }),
                            ),
                    )
                    .into_any_element()
            })
            // BAND 2 + BAND 3: 展开态显示
            .when(expanded, |root| {
                let stage_el = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_h(px(0.0))
                    .child(match self.active_view {
                        ActiveView::Settings => self.render_settings_stage(cx),
                        ActiveView::Clipboard => self.render_clipboard_stage(cx),
                        ActiveView::Scratchpad => self.render_scratchpad_stage(cx),
                        ActiveView::Snippets => self.render_snippets_stage(cx),
                        ActiveView::Lexicon => self.render_lexicon_stage(cx),
                        ActiveView::OcrTranslate => self.render_ocr_translate_stage(cx),
                        ActiveView::PeerLink => self.render_peer_link_stage(cx),
                        ActiveView::Launcher => self.render_launcher_stage(cx).into_any_element(),
                    })
                    .with_animation(
                        ("nookim-stage-fade", stage_epoch),
                        NookimMotion::stage_fade_animation(),
                        |el, v| el.opacity(v),
                    );

                root.child(stage_el).when(show_footer, |root| {
                    root.child(
                    div()
                        .h(px(FOOTER_HEIGHT))
                        .flex_shrink_0()
                        .px(px(14.0))
                        .bg(t.footer_bg)
                        .border_t_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .text_xs()
                                .text_color(t.text_muted)
                                .whitespace_nowrap()
                                .child(footer_status),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .when_some(secondary_kill_hint, |bar, kill_cap| {
                                    bar.child(
                                        div()
                                            .id("footer-kill")
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if let Some(hit) =
                                                    this.hits.get(this.selected).cloned()
                                                    && let Some(kill_act) =
                                                        Self::selected_kill_action(&hit).cloned()
                                                {
                                                    this.arm_or_execute_hit_action(
                                                        &hit,
                                                        &kill_act.id,
                                                        &kill_act.label,
                                                        kill_act.requires_confirmation,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            }))
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_muted)
                                                    .child("结束"),
                                            )
                                            .child(self.render_keycap(kill_cap, false)),
                                    )
                                    .child(div().text_xs().text_color(t.hairline).child("|"))
                                })
                                .when(self.active_view != ActiveView::Settings, |bar| {
                                    bar.child(
                                        div()
                                            .id("footer-primary")
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_selected(window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .path(primary_icon)
                                                    .size(px(14.0))
                                                    .text_color(t.text_primary),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_primary)
                                                    .child(primary_label),
                                            )
                                            .child(self.render_keycap("↵", true)),
                                    )
                                    .child(div().text_xs().text_color(t.hairline).child("|"))
                                })
                                .child(
                                    div()
                                        .id("action-menu-trigger")
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.action_menu_open = !this.action_menu_open;
                                            if this.action_menu_open {
                                                this.pending_confirm = None;
                                                this.popover_epoch =
                                                    this.popover_epoch.wrapping_add(1);
                                            }
                                            this.action_menu_index = 0;
                                            this.sync_window_height(window, cx);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(t.text_muted)
                                                .child("更多动作"),
                                        )
                                        .child(self.render_keycap(mod_cap, false))
                                        .child(self.render_keycap("K", false)),
                                ),
                        ),
                    )
                })
            })
            // 动作菜单弹层（Ctrl+K / ⌘K 上浮淡入 + 独占焦点）
            .when(self.action_menu_open, |root| {
                root.child(
                    div()
                        .absolute()
                        .right(px(12.0))
                        .bottom(px(42.0))
                        .w(px(254.0))
                        .p(px(5.0))
                        .rounded(px(10.0))
                        .bg(t.footer_bg)
                        .border_1()
                        .border_color(t.window_border)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(popover_actions.into_iter().enumerate().map(|(idx, item)| {
                            let is_sel = idx == self.action_menu_index;
                            let kind = item.kind;
                            div()
                                .id(("popover-act", idx))
                                .h(px(32.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .bg(if is_sel {
                                    t.selected_bg
                                } else {
                                    gpui::rgba(0x00000000)
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run_popover_action(kind.clone(), window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            svg()
                                                .path(item.icon_path)
                                                .size(px(14.0))
                                                .text_color(if is_sel {
                                                    t.accent_metallic
                                                } else {
                                                    t.text_muted
                                                }),
                                        )
                                        .child(div().text_color(t.text_primary).child(item.label)),
                                )
                                .child(div().text_color(t.text_muted).child(item.hint))
                        }))
                        .with_animation(
                            ("nookim-popover", popover_epoch),
                            NookimMotion::popover_animation(),
                            |el, v| el.opacity(v).bottom(px(36.0 + 6.0 * v)),
                        ),
                )
            })
            .when_some(
                self.pending_confirm
                    .as_ref()
                    .filter(|_| !self.action_menu_open),
                |root, pending| {
                    let is_light = matches!(t.mode, ThemeMode::AnodizedSilver);
                    let mono_font: SharedString = if is_macos {
                        "Menlo".into()
                    } else {
                        "Consolas".into()
                    };
                    let prompt_text = compact_confirm_prompt(&pending.action_id, &pending.label);
                    let prompt_icon = confirm_prompt_icon(&pending.action_id, &pending.label);
                    let confirm_epoch = pending.epoch;
                    let pill_bg = if is_light { t.elevated_bg } else { t.footer_bg };
                    let pill_border = if is_light {
                        gpui::rgba(0x1e293b24)
                    } else {
                        gpui::rgba(0xe2e8f028)
                    };
                    let icon_badge_bg = if is_light {
                        gpui::rgba(0xb91c1c12)
                    } else {
                        gpui::rgba(0xfca5a51c)
                    };
                    let ok_bg = if is_light {
                        gpui::rgba(0xb91c1c12)
                    } else {
                        gpui::rgba(0xfca5a51c)
                    };
                    let ok_hover_bg = if is_light {
                        gpui::rgba(0xb91c1c22)
                    } else {
                        gpui::rgba(0xfca5a52e)
                    };
                    let ok_border = if is_light {
                        gpui::rgba(0xb91c1c2e)
                    } else {
                        gpui::rgba(0xfca5a538)
                    };
                    let ok_cap_bg = if is_light {
                        gpui::rgba(0xffffffde)
                    } else {
                        gpui::rgba(0x00000038)
                    };
                    let ok_cap_border = if is_light {
                        gpui::rgba(0xb91c1c22)
                    } else {
                        gpui::rgba(0xfca5a526)
                    };
                    let cancel_hover_bg = if is_light { t.window_bg } else { t.selected_bg };

                    root.child(
                        div()
                            .absolute()
                            .left(px(16.0))
                            .right(px(16.0))
                            .bottom(px(48.0))
                            .flex()
                            .justify_center()
                            .child(
                                div()
                                    .id(("nookim-confirm-pill", confirm_epoch as usize))
                                    .h(px(36.0))
                                    .pl(px(7.0))
                                    .pr(px(7.0))
                                    .rounded_full()
                                    .bg(pill_bg)
                                    .border_1()
                                    .border_color(pill_border)
                                    .shadow(vec![
                                        BoxShadow::new(
                                            px(0.0),
                                            px(6.0),
                                            if is_light {
                                                gpui::rgba(0x0f172a20).into()
                                            } else {
                                                gpui::rgba(0x00000066).into()
                                            },
                                        )
                                        .blur_radius(px(18.0)),
                                        BoxShadow::new(
                                            px(0.0),
                                            px(1.5),
                                            if is_light {
                                                gpui::rgba(0x0f172a12).into()
                                            } else {
                                                gpui::rgba(0x00000040).into()
                                            },
                                        )
                                        .blur_radius(px(4.0)),
                                    ])
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded_full()
                                            .bg(icon_badge_bg)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .child(
                                                svg()
                                                    .path(prompt_icon)
                                                    .size(px(12.5))
                                                    .text_color(t.signal_err),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(t.text_primary)
                                            .whitespace_nowrap()
                                            .child(prompt_text),
                                    )
                                    .child(
                                        div()
                                            .w(px(1.0))
                                            .h(px(14.0))
                                            .mx(px(1.0))
                                            .bg(t.hairline),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                div()
                                                    .id("confirm-pill-ok")
                                                    .h(px(24.0))
                                                    .pl(px(7.5))
                                                    .pr(px(5.5))
                                                    .rounded_full()
                                                    .bg(ok_bg)
                                                    .border_1()
                                                    .border_color(ok_border)
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.5))
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(ok_hover_bg))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.confirm_pending_action(window, cx);
                                                        },
                                                    ))
                                                    .child(
                                                        svg()
                                                            .path("icons/check.svg")
                                                            .size(px(12.0))
                                                            .text_color(t.signal_err),
                                                    )
                                                    .child(
                                                        div()
                                                            .min_w(px(18.0))
                                                            .h(px(16.0))
                                                            .px(px(4.0))
                                                            .rounded(px(4.5))
                                                            .bg(ok_cap_bg)
                                                            .border_1()
                                                            .border_color(ok_cap_border)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .text_size(px(10.5))
                                                            .text_color(t.signal_err)
                                                            .child("↵"),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("confirm-pill-cancel")
                                                    .h(px(24.0))
                                                    .pl(px(6.5))
                                                    .pr(px(5.5))
                                                    .rounded_full()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .cursor_pointer()
                                                    .hover(move |s| s.bg(cancel_hover_bg))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.pending_confirm = None;
                                                            this.sync_window_height(window, cx);
                                                            cx.notify();
                                                        },
                                                    ))
                                                    .child(
                                                        svg()
                                                            .path("icons/x.svg")
                                                            .size(px(11.5))
                                                            .text_color(t.text_muted),
                                                    )
                                                    .child(
                                                        div()
                                                            .h(px(16.0))
                                                            .px(px(4.5))
                                                            .rounded(px(4.5))
                                                            .bg(t.keycap_bg)
                                                            .border_1()
                                                            .border_color(t.keycap_border)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .font_family(mono_font)
                                                            .text_size(px(9.5))
                                                            .text_color(t.text_muted)
                                                            .child("Esc"),
                                                    ),
                                            ),
                                    ),
                            )
                            .with_animation(
                                ("nookim-confirm-pill-anim", confirm_epoch),
                                NookimMotion::popover_animation(),
                                |el, v| el.opacity(v).bottom(px(42.0 + 6.0 * v)),
                            ),
                    )
                },
            )
            .when_some(self.toast.active(), |root, (msg, epoch)| {
                root.child(render_toast_pill(msg, epoch, t))
            });

        let animated_shell = if is_macos {
            div()
                .size_full()
                .child(card.h_full())
                .into_any_element()
        } else {
            let card = card.with_spring(
                "nookim-panel-height",
                NookimMotion::height_spring(target_card_height),
                |el, h| el.h(h),
            );
            if is_hiding {
                div()
                    .w_full()
                    .child(card)
                    .with_animation(
                        ("nookim-exit", hide_epoch),
                        NookimMotion::exit_animation(),
                        |el, v| el.opacity(1.0 - v).mt(px(v * 6.0)),
                    )
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .child(card)
                    .with_animation(
                        ("nookim-appear", show_epoch),
                        NookimMotion::enter_animation(),
                        |el, v| el.opacity(v).mt(px((1.0 - v) * 6.0)),
                    )
                    .into_any_element()
            }
        };

        div()
            .track_focus(&self.focus_handle)
            .font_family(font_family)
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(animated_shell)
    }
}

fn keystroke_to_hotkey_spec(ks: &gpui::Keystroke) -> Option<HotkeySpec> {
    let mut modifiers = Vec::new();
    if ks.modifiers.control {
        modifiers.push(HotkeyModifier::Ctrl);
    }
    if ks.modifiers.alt {
        modifiers.push(HotkeyModifier::Alt);
    }
    if ks.modifiers.shift {
        modifiers.push(HotkeyModifier::Shift);
    }
    if ks.modifiers.platform {
        modifiers.push(HotkeyModifier::Meta);
    }
    let raw_key = ks.key.trim();
    if raw_key.is_empty()
        || matches!(
            raw_key.to_ascii_lowercase().as_str(),
            "control" | "alt" | "shift" | "meta" | "super" | "command"
        )
    {
        return None;
    }

    let is_function_key = {
        let lower = raw_key.to_ascii_lowercase();
        lower.starts_with('f') && lower.len() >= 2 && lower[1..].chars().all(|c| c.is_ascii_digit())
    };
    if modifiers.is_empty() && !is_function_key {
        return None;
    }

    let combined = if modifiers.is_empty() {
        raw_key.to_string()
    } else {
        format!(
            "{}+{}",
            modifiers
                .iter()
                .map(|m| m.canonical_label())
                .collect::<Vec<_>>()
                .join("+"),
            raw_key
        )
    };
    HotkeySpec::parse(&combined)
}

fn extract_raw_window_id(window: &Window) -> Option<isize> {
    let handle = <Window as HasWindowHandle>::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        RawWindowHandle::AppKit(appkit) => Some(appkit.ns_view.as_ptr() as isize),
        _ => None,
    }
}

fn initial_top_mid_bounds(cx: &App) -> Bounds<Pixels> {
    let target_size = size(px(WINDOW_WIDTH), px(COLLAPSED_HEIGHT + HWND_MOTION_MARGIN));
    if let Some(display) = cx.primary_display() {
        let db = display.bounds();
        let x = db.origin.x + (db.size.width - target_size.width) * 0.5;
        let top_offset = (db.size.height * 0.18).max(px(64.0));
        let y = db.origin.y + top_offset;
        Bounds::new(Point::new(x, y), target_size)
    } else {
        Bounds::centered(None, target_size, cx)
    }
}

pub(crate) fn clamp_char_boundary(text: &str, idx: usize) -> usize {
    let mut pos = idx.min(text.len());
    while pos > 0 && !text.is_char_boundary(pos) {
        pos -= 1;
    }
    pos
}

fn utf16_to_utf8(text: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_count >= utf16_offset {
            return byte_idx;
        }
        u16_count += ch.len_utf16();
    }
    text.len()
}

fn utf8_to_utf16(text: &str, utf8_offset: usize) -> usize {
    let clamped = utf8_offset.min(text.len());
    text[..clamped].encode_utf16().count()
}

pub fn run_shell(runtime: ShellRuntime) {
    let runtime = Arc::new(runtime);
    let active_icon_pack: Arc<RwLock<Option<String>>> = Arc::new(RwLock::new(None));
    let assets = NookimAssets::new(runtime.config_dir.clone(), active_icon_pack.clone());
    gpui_platform::application()
        .with_assets(assets)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "macos")]
            cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
            cx.activate(true);
            let bounds = initial_top_mid_bounds(cx);
            let options = WindowOptions {
                kind: WindowKind::PopUp,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                window_background: if cfg!(target_os = "macos") {
                    WindowBackgroundAppearance::Opaque
                } else {
                    WindowBackgroundAppearance::Transparent
                },
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                focus: true,
                show: true,
                ..Default::default()
            };

            let rt = runtime.clone();
            let icon_pack = active_icon_pack.clone();
            cx.open_window(options, move |window, cx| {
                let focus_handle = cx.focus_handle();
                window.focus(&focus_handle, cx);
                window.activate_window();
                cx.new(|cx| NookimWindow::new(rt, icon_pack, focus_handle, window, cx))
            })
            .detach();
            cx.activate(true);
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caret_blink_toggles_on_interval_resets_and_pauses_when_inactive() {
        let t0 = Instant::now();
        let mut blink = CaretBlinkState::new(t0);
        assert!(blink.visible);

        assert!(!blink.tick(t0 + Duration::from_millis(529), true));
        assert!(blink.visible);

        assert!(blink.tick(t0 + CARET_BLINK_INTERVAL, true));
        assert!(!blink.visible);

        assert!(blink.tick(t0 + CARET_BLINK_INTERVAL * 2, true));
        assert!(blink.visible);

        assert!(blink.tick(t0 + CARET_BLINK_INTERVAL * 3, true));
        assert!(!blink.visible);

        let t_reset = t0 + CARET_BLINK_INTERVAL * 3 + Duration::from_millis(100);
        assert!(blink.reset(t_reset));
        assert!(blink.visible);
        assert!(!blink.tick(t_reset + Duration::from_millis(400), true));
        assert!(blink.tick(t_reset + CARET_BLINK_INTERVAL, true));
        assert!(!blink.visible);

        let t_inactive = t_reset + CARET_BLINK_INTERVAL + Duration::from_millis(50);
        assert!(blink.tick(t_inactive, false));
        assert!(blink.visible);
        assert!(!blink.tick(t_inactive + CARET_BLINK_INTERVAL * 2, false));
        assert!(blink.visible);
    }

    #[test]
    fn parse_proc_row_splits_port_name_runtime_and_metrics_cleanly() {
        let hit = QueryHit {
            module_id: "builtin.proc".into(),
            id: "proc.20569".into(),
            icon: "web".into(),
            icon_image: None,
            title: ":3010 · shengfang/web (bun)".into(),
            meta: Some("PID 20569 · +4 端口 · 1.1 GB".into()),
            inline_answer: Some("http://localhost:3010".into()),
            score: 860,
            signal: RowSignal::None,
            primary_action: nookim_sdk::Action {
                id: "open_port::http://localhost:3010".into(),
                label: "打开 localhost".into(),
                icon: "web".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: vec![nookim_sdk::Action {
                id: "open_cwd::/opt/projects/shengfang".into(),
                label: "打开目录".into(),
                icon: "folder".into(),
                shortcut: None,
                requires_confirmation: false,
            }],
        };

        let parsed = parse_proc_row(&hit);
        assert_eq!(parsed.port.as_deref(), Some(":3010"));
        assert_eq!(parsed.name, "shengfang/web");
        assert_eq!(parsed.runtime.as_deref(), Some("bun"));
        assert_eq!(parsed.extra_ports.as_deref(), Some("+4"));
        assert_eq!(parsed.memory.as_deref(), Some("1.1 GB"));
        assert!(parsed.is_heavy_mem);
        assert_eq!(parsed.pid.as_deref(), Some("PID 20569"));
        assert!(!parsed.is_orphan);
        assert_eq!(
            selected_proc_footer_context(&hit),
            "localhost:3010 · /opt/projects/shengfang"
        );
    }

    #[test]
    fn compact_confirm_prompt_maps_to_four_char_phrases() {
        assert_eq!(
            compact_confirm_prompt("kill_tree::75200", "结束进程树"),
            "确认结束"
        );
        assert_eq!(compact_confirm_prompt("remove_item", "删除记录"), "确认删除");
        assert_eq!(compact_confirm_prompt("run_cmd", "运行"), "确认运行");
        assert_eq!(compact_confirm_prompt("custom_act", "重置"), "是否确认");
    }
}
