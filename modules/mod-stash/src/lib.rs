use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use nookim_kernel::ScopedStorage;
use nookim_platform::{DesktopEdge, create_platform_hal};
use nookim_sdk::{
    Action, ActionOutcome, Capability, ListRow, McpExposurePolicy, ModuleContext, ModuleError,
    ModuleManifest, ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal,
    SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};
use serde::{Deserialize, Serialize};

pub const MODULE_ID: &str = "builtin.stash";
pub const SURFACE_MAIN_ID: &str = "stash.main";
pub const ACTION_OPEN: &str = "stash.open";
pub const ACTION_CAPTURE_CLIPBOARD: &str = "stash.capture_clipboard";
pub const ACTION_CLEAR: &str = "stash.clear";
pub const DEFAULT_TTL_MS: u64 = 24 * 60 * 60 * 1000;

const STORAGE_KEY_ITEMS: &str = "items";
const STORAGE_KEY_EDGE: &str = "edge";
const MAX_TEXT_TITLE_CHARS: usize = 48;

static NEXT_ITEM_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StashKind {
    File { path: PathBuf },
    Text { content: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashItem {
    pub id: String,
    pub kind: StashKind,
    pub title: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

impl StashItem {
    pub fn is_expired_at(&self, now_ms: u64) -> bool {
        self.expires_at_ms != 0 && self.expires_at_ms <= now_ms
    }
}

#[derive(Clone)]
pub struct StashHandle {
    storage: Arc<ScopedStorage>,
    write_lock: Arc<Mutex<()>>,
    revision: Arc<AtomicU64>,
}

impl StashHandle {
    pub fn new(storage: Arc<ScopedStorage>) -> Self {
        Self {
            storage,
            write_lock: Arc::new(Mutex::new(())),
            revision: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn version(&self) -> u64 {
        self.revision.load(Ordering::Relaxed)
    }

    fn bump_version(&self) {
        self.revision.fetch_add(1, Ordering::Relaxed);
    }

    pub fn edge(&self) -> DesktopEdge {
        match self.storage.get_kv(MODULE_ID, STORAGE_KEY_EDGE) {
            Ok(Some(raw)) if raw.trim().eq_ignore_ascii_case("left") => DesktopEdge::Left,
            _ => DesktopEdge::Right,
        }
    }

    pub fn set_edge(&self, edge: DesktopEdge) {
        let value = match edge {
            DesktopEdge::Left => "left",
            DesktopEdge::Right => "right",
        };
        let _ = self.storage.put_kv(MODULE_ID, STORAGE_KEY_EDGE, value);
        self.bump_version();
    }

    pub fn add_file(&self, path: PathBuf, ttl_ms: Option<u64>) -> StashItem {
        self.add_file_at(path, ttl_ms, current_time_ms())
    }

    pub fn add_files(&self, paths: Vec<PathBuf>, ttl_ms: Option<u64>) -> Vec<StashItem> {
        let now_ms = current_time_ms();
        paths
            .into_iter()
            .map(|p| self.add_file_at(p, ttl_ms, now_ms))
            .collect()
    }

    pub fn add_file_at(&self, path: PathBuf, ttl_ms: Option<u64>, now_ms: u64) -> StashItem {
        let title = derive_file_title(&path);
        self.insert_item(StashKind::File { path }, title, ttl_ms, now_ms)
    }

    pub fn add_text(&self, text: String, ttl_ms: Option<u64>) -> StashItem {
        self.add_text_at(text, ttl_ms, current_time_ms())
    }

    pub fn add_text_at(&self, text: String, ttl_ms: Option<u64>, now_ms: u64) -> StashItem {
        let title = derive_text_title(&text);
        self.insert_item(StashKind::Text { content: text }, title, ttl_ms, now_ms)
    }

    pub fn remove(&self, id: &str) -> bool {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = self.load_items_locked();
        let before = items.len();
        items.retain(|item| item.id != id);
        if items.len() == before {
            return false;
        }
        self.save_items_locked(&items);
        self.bump_version();
        true
    }

    pub fn clear(&self) {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.save_items_locked(&[]);
        self.bump_version();
    }

    pub fn list_active(&self) -> Vec<StashItem> {
        self.list_active_at(current_time_ms())
    }

    pub fn list_active_at(&self, now_ms: u64) -> Vec<StashItem> {
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = self.load_items_locked();
        let before = items.len();
        items.retain(|item| !item.is_expired_at(now_ms));
        if items.len() != before {
            self.save_items_locked(&items);
            self.bump_version();
        }
        items.sort_by(|a, b| b.created_at_ms.cmp(&a.created_at_ms));
        items
    }

    pub fn search(&self, query: &str) -> Vec<StashItem> {
        let needle = query.trim().to_lowercase();
        let items = self.list_active();
        if needle.is_empty() {
            return items;
        }
        items
            .into_iter()
            .filter(|item| item_matches_query(item, &needle))
            .collect()
    }

    pub fn drag_paths(&self, raw_window_id: isize, ids: &[String]) -> Result<usize, String> {
        let active = self.list_active();
        let mut paths = Vec::new();
        for id in ids {
            if let Some(item) = active.iter().find(|it| &it.id == id)
                && let StashKind::File { path } = &item.kind
                && path.exists()
                && !paths.contains(path)
            {
                paths.push(path.clone());
            }
        }
        if paths.is_empty() {
            return Err("没有可拖出的有效文件".into());
        }
        nookim_platform::start_native_file_drag(raw_window_id, &paths)
            .map_err(|e| e.to_string())?;
        Ok(paths.len())
    }

    fn get_active(&self, id: &str) -> Option<StashItem> {
        self.list_active().into_iter().find(|item| item.id == id)
    }

    fn insert_item(
        &self,
        kind: StashKind,
        title: String,
        ttl_ms: Option<u64>,
        now_ms: u64,
    ) -> StashItem {
        let expires_at_ms = match ttl_ms {
            None => now_ms.saturating_add(DEFAULT_TTL_MS),
            Some(0) => 0,
            Some(ttl) => now_ms.saturating_add(ttl),
        };
        let _guard = self.write_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut items = self.load_items_locked();
        items.retain(|item| !item.is_expired_at(now_ms));

        if let StashKind::File { path: ref incoming } = kind
            && let Some(pos) = items.iter().position(|existing| {
                matches!(&existing.kind, StashKind::File { path } if path == incoming)
            })
        {
            let mut updated = items.remove(pos);
            updated.title = title;
            updated.created_at_ms = now_ms;
            updated.expires_at_ms = expires_at_ms;
            items.insert(0, updated.clone());
            self.save_items_locked(&items);
            self.bump_version();
            return updated;
        }

        let id = loop {
            let seq = NEXT_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
            let candidate = format!("stash-{now_ms}-{seq}");
            if !items.iter().any(|item| item.id == candidate) {
                break candidate;
            }
        };

        let item = StashItem {
            id,
            kind,
            title,
            created_at_ms: now_ms,
            expires_at_ms,
        };
        items.insert(0, item.clone());
        self.save_items_locked(&items);
        self.bump_version();
        item
    }

    fn load_items_locked(&self) -> Vec<StashItem> {
        match self.storage.get_kv(MODULE_ID, STORAGE_KEY_ITEMS) {
            Ok(Some(raw)) => serde_json::from_str(&raw).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn save_items_locked(&self, items: &[StashItem]) {
        if let Ok(json) = serde_json::to_string(items) {
            let _ = self.storage.put_kv(MODULE_ID, STORAGE_KEY_ITEMS, &json);
        }
    }
}

pub struct StashModule {
    manifest: ModuleManifest,
    handle: StashHandle,
}

impl StashModule {
    pub fn new(storage: Arc<ScopedStorage>) -> (Self, StashHandle) {
        let handle = StashHandle::new(storage);
        let module = Self::from_handle(handle.clone());
        (module, handle)
    }

    pub fn from_handle(handle: StashHandle) -> Self {
        Self {
            manifest: ModuleManifest {
                id: MODULE_ID,
                name: "暂存格",
                icon: "folder",
                triggers: &["stash", "暂存"],
                capabilities: &[Capability::StashFile],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle,
        }
    }

    pub fn handle(&self) -> &StashHandle {
        &self.handle
    }

    fn build_main_surface(&self) -> UiSurfaceHandle {
        let rows = self
            .handle
            .list_active()
            .into_iter()
            .map(item_to_list_row)
            .collect();
        UiSurfaceHandle::new(
            self.manifest.id,
            SURFACE_MAIN_ID,
            UiSurfaceSpec::DropGrid { items: rows },
        )
    }
}

impl NookimModule for StashModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let raw = input.raw_input.trim();
        if raw.is_empty() {
            return Vec::new();
        }
        let lower = raw.to_lowercase();
        let is_trigger = lower == "stash" || raw == "暂存";
        let trigger_arg = raw.split_once(char::is_whitespace).and_then(|(head, rest)| {
            let head_lower = head.to_lowercase();
            (head_lower == "stash" || head == "暂存").then(|| rest.trim())
        });

        let mut hits = Vec::new();
        if is_trigger || trigger_arg.is_some() {
            let count = self.handle.list_active().len();
            hits.push(QueryHit {
                module_id: self.manifest.id.into(),
                id: ACTION_OPEN.into(),
                icon: "folder".into(),
                icon_image: None,
                title: "打开暂存格".into(),
                meta: Some(format!("{count} 项暂存")),
                inline_answer: None,
                score: 950,
                signal: RowSignal::None,
                primary_action: Action {
                    id: ACTION_OPEN.into(),
                    label: "打开暂存格".into(),
                    icon: "folder".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
            hits.push(QueryHit {
                module_id: self.manifest.id.into(),
                id: ACTION_CAPTURE_CLIPBOARD.into(),
                icon: "clipboard".into(),
                icon_image: None,
                title: "暂存剪贴板内容".into(),
                meta: Some("保存当前剪贴板文本至暂存格".into()),
                inline_answer: None,
                score: 940,
                signal: RowSignal::None,
                primary_action: Action {
                    id: ACTION_CAPTURE_CLIPBOARD.into(),
                    label: "暂存剪贴板".into(),
                    icon: "clipboard".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
        }

        let needle = trigger_arg.unwrap_or(raw).to_lowercase();
        if !needle.is_empty() {
            for item in self.handle.list_active() {
                if item.title.to_lowercase().contains(&needle) {
                    hits.push(build_item_hit(self.manifest.id, &item));
                }
            }
        }
        hits
    }

    fn open_surface(
        &self,
        entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        if entry_id == SURFACE_MAIN_ID {
            Ok(self.build_main_surface())
        } else {
            Err(ModuleError::Execution(format!(
                "surface not supported: {entry_id}"
            )))
        }
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if action_id == ACTION_OPEN {
            return Ok(ActionOutcome::OpenSurface(self.build_main_surface()));
        }
        if action_id == ACTION_CAPTURE_CLIPBOARD {
            let hal = create_platform_hal();
            return Ok(match hal.read_clipboard_text() {
                Ok(Some(text)) if !text.trim().is_empty() => {
                    let item = self.handle.add_text(text, None);
                    ActionOutcome::StatusHint(format!("已暂存：{}", item.title))
                }
                Ok(_) => ActionOutcome::StatusHint("剪贴板暂无可暂存文本".into()),
                Err(err) => ActionOutcome::StatusHint(format!("读取剪贴板失败：{err}")),
            });
        }
        if action_id == ACTION_CLEAR {
            self.handle.clear();
            return Ok(ActionOutcome::StatusHint(
                "已清空暂存格（原文件未删除）".into(),
            ));
        }
        if let Some(id) = action_id.strip_prefix("stash.copy_text::") {
            return Ok(match self.handle.get_active(id) {
                Some(StashItem {
                    kind: StashKind::Text { content },
                    ..
                }) => ActionOutcome::CopyToClipboard(content),
                Some(StashItem {
                    kind: StashKind::File { path },
                    ..
                }) => ActionOutcome::CopyToClipboard(path.to_string_lossy().into_owned()),
                None => ActionOutcome::StatusHint("暂存项已过期或不存在".into()),
            });
        }
        if let Some(id) = action_id.strip_prefix("stash.copy_path::") {
            return Ok(match self.handle.get_active(id) {
                Some(StashItem {
                    kind: StashKind::File { path },
                    ..
                }) => ActionOutcome::CopyToClipboard(path.to_string_lossy().into_owned()),
                Some(StashItem {
                    kind: StashKind::Text { content },
                    ..
                }) => ActionOutcome::CopyToClipboard(content),
                None => ActionOutcome::StatusHint("暂存项已过期或不存在".into()),
            });
        }
        if let Some(id) = action_id.strip_prefix("stash.remove::") {
            return Ok(if self.handle.remove(id) {
                ActionOutcome::StatusHint("已从暂存格移除（原文件未删除）".into())
            } else {
                ActionOutcome::StatusHint("未找到对应暂存项".into())
            });
        }
        Err(ModuleError::InvalidPayload(format!(
            "未知暂存格动作：{action_id}"
        )))
    }
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn derive_file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn derive_text_title(content: &str) -> String {
    let first_line = content
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("空文本");
    let mut chars = first_line.chars();
    let head: String = chars.by_ref().take(MAX_TEXT_TITLE_CHARS).collect();
    if chars.next().is_some() {
        let trimmed: String = head.chars().take(MAX_TEXT_TITLE_CHARS - 1).collect();
        format!("{trimmed}…")
    } else {
        head
    }
}

fn item_matches_query(item: &StashItem, needle: &str) -> bool {
    if item.title.to_lowercase().contains(needle) {
        return true;
    }
    match &item.kind {
        StashKind::File { path } => path.to_string_lossy().to_lowercase().contains(needle),
        StashKind::Text { content } => content.to_lowercase().contains(needle),
    }
}

fn item_meta(item: &StashItem) -> String {
    let kind_label = match &item.kind {
        StashKind::File { .. } => "文件",
        StashKind::Text { .. } => "文本",
    };
    if item.expires_at_ms == 0 {
        format!("暂存{kind_label} · 永不过期")
    } else {
        format!("暂存{kind_label}")
    }
}

fn item_to_list_row(item: StashItem) -> ListRow {
    let icon = match &item.kind {
        StashKind::File { path } => {
            if path.exists() {
                "folder"
            } else {
                "trash"
            }
        }
        StashKind::Text { .. } => "copy",
    };
    let signal = match &item.kind {
        StashKind::File { path } if !path.exists() => RowSignal::Warn,
        _ => RowSignal::None,
    };
    let meta = item_meta(&item);
    ListRow {
        id: item.id,
        icon: icon.into(),
        title: item.title,
        meta: Some(meta),
        shortcut: None,
        signal,
    }
}

fn build_item_hit(module_id: &str, item: &StashItem) -> QueryHit {
    let (icon, primary_id, primary_label) = match &item.kind {
        StashKind::File { .. } => ("folder", format!("stash.copy_path::{}", item.id), "复制路径"),
        StashKind::Text { .. } => ("copy", format!("stash.copy_text::{}", item.id), "复制文本"),
    };
    QueryHit {
        module_id: module_id.into(),
        id: format!("stash.item.{}", item.id),
        icon: icon.into(),
        icon_image: None,
        title: item.title.clone(),
        meta: Some(item_meta(item)),
        inline_answer: None,
        score: 820,
        signal: RowSignal::None,
        primary_action: Action {
            id: primary_id,
            label: primary_label.into(),
            icon: "copy".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![
            Action {
                id: ACTION_OPEN.into(),
                label: "打开暂存格".into(),
                icon: "folder".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("stash.remove::{}", item.id),
                label: "移除暂存项".into(),
                icon: "trash".into(),
                shortcut: None,
                requires_confirmation: false,
            },
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nookim_sdk::{PermissionReport, TargetPrivilege};

    fn test_storage() -> Arc<ScopedStorage> {
        Arc::new(ScopedStorage::open_in_memory().unwrap())
    }

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: MODULE_ID.into(),
            data_dir: std::env::temp_dir(),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        }
    }

    fn make_temp_file(tag: &str) -> PathBuf {
        let seq = NEXT_ITEM_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nookim-mod-stash-test-{}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("{tag}.txt"));
        std::fs::write(&file, format!("payload:{tag}")).unwrap();
        file
    }

    #[test]
    fn add_file_and_text_defaults_and_truncation() {
        let handle = StashHandle::new(test_storage());
        let file_path = make_temp_file("季度报告");
        let file_item = handle.add_file_at(file_path.clone(), None, 1_000);
        assert_eq!(file_item.title, "季度报告.txt");
        assert_eq!(file_item.created_at_ms, 1_000);
        assert_eq!(file_item.expires_at_ms, 1_000 + DEFAULT_TTL_MS);
        assert_eq!(file_item.kind, StashKind::File { path: file_path.clone() });

        let long_line = "  \n\n第一行非常长的中文和英文混合标题内容用于验证四十八个字符边界是否能够被安全地截断处理而不会panic  \n第二行";
        let text_item = handle.add_text_at(long_line.into(), Some(0), 2_000);
        assert_eq!(text_item.expires_at_ms, 0);
        assert!(text_item.title.chars().count() <= 48);
        assert!(text_item.title.ends_with('…'));
        assert!(text_item.title.starts_with("第一行"));

        let short_item = handle.add_text_at("\n  短标题  \n正文".into(), Some(5_000), 3_000);
        assert_eq!(short_item.title, "短标题");
        assert_eq!(short_item.expires_at_ms, 8_000);

        let _ = std::fs::remove_dir_all(file_path.parent().unwrap());
    }

    #[test]
    fn expiry_cleanup_and_newest_first_order() {
        let storage = test_storage();
        let handle = StashHandle::new(storage.clone());

        let old = handle.add_text_at("旧条目".into(), Some(1_000), 100);
        let mid = handle.add_text_at("中条目".into(), Some(5_000), 200);
        let never = handle.add_text_at("永久条目".into(), Some(0), 300);

        let at_500 = handle.list_active_at(500);
        assert_eq!(
            at_500.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec![never.id.as_str(), mid.id.as_str(), old.id.as_str()]
        );

        let at_1100 = handle.list_active_at(1_100);
        assert_eq!(
            at_1100.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec![never.id.as_str(), mid.id.as_str()]
        );

        let at_99999 = handle.list_active_at(99_999);
        assert_eq!(at_99999.len(), 1);
        assert_eq!(at_99999[0].id, never.id);

        let raw = storage.get_kv(MODULE_ID, STORAGE_KEY_ITEMS).unwrap().unwrap();
        let persisted: Vec<StashItem> = serde_json::from_str(&raw).unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(persisted[0].id, never.id);
    }

    #[test]
    fn remove_clear_and_expire_never_delete_source_files() {
        let handle = StashHandle::new(test_storage());
        let f_remove = make_temp_file("remove_me");
        let f_clear = make_temp_file("clear_me");
        let f_expire = make_temp_file("expire_me");

        let it_remove = handle.add_file_at(f_remove.clone(), None, 1_000);
        let _it_clear = handle.add_file_at(f_clear.clone(), None, 1_000);
        let _it_expire = handle.add_file_at(f_expire.clone(), Some(500), 1_000);

        assert!(handle.remove(&it_remove.id));
        assert!(!handle.remove("missing-id"));
        assert!(f_remove.exists());

        let active = handle.list_active_at(2_000);
        assert_eq!(active.len(), 1);
        assert!(f_expire.exists());

        handle.clear();
        assert!(handle.list_active_at(2_000).is_empty());
        assert!(f_clear.exists());
        assert!(f_remove.exists());
        assert!(f_expire.exists());

        let _ = std::fs::remove_dir_all(f_remove.parent().unwrap());
        let _ = std::fs::remove_dir_all(f_clear.parent().unwrap());
        let _ = std::fs::remove_dir_all(f_expire.parent().unwrap());
    }

    #[test]
    fn persistence_across_handles_and_search_filtering() {
        let storage = test_storage();
        let h1 = StashHandle::new(storage.clone());
        let file = make_temp_file("design_spec");
        h1.add_file(file.clone(), Some(0));
        h1.add_text("Hello Rust Workspace".into(), Some(0));
        h1.add_text("部署脚本检查".into(), Some(0));

        let h2 = StashHandle::new(storage);
        assert_eq!(h2.list_active().len(), 3);
        assert_eq!(h2.search("rust").len(), 1);
        assert_eq!(h2.search("部署").len(), 1);
        assert_eq!(h2.search("DESIGN_SPEC").len(), 1);
        assert!(h2.search("不存在的关键字").is_empty());
        assert_eq!(h2.search("").len(), 3);

        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn module_manifest_query_and_actions() {
        let (module, handle) = StashModule::new(test_storage());
        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.stash");
        assert_eq!(manifest.name, "暂存格");
        assert!(manifest.default_enabled);
        assert!(!manifest.core_locked);
        assert!(matches!(manifest.supported_os, SupportedOs::All));
        assert_eq!(manifest.triggers, &["stash", "暂存"]);

        let item = handle.add_text("临时备忘录".into(), Some(0));

        for trigger in ["stash", "STASH", "暂存"] {
            let hits = module.query(&QueryContext {
                raw_input: trigger.into(),
                clipboard: None,
            });
            let ids: Vec<&str> = hits.iter().map(|h| h.id.as_str()).collect();
            assert!(ids.contains(&ACTION_OPEN));
            assert!(ids.contains(&ACTION_CAPTURE_CLIPBOARD));
        }

        let item_hits = module.query(&QueryContext {
            raw_input: "备忘".into(),
            clipboard: None,
        });
        assert_eq!(item_hits.len(), 1);
        assert_eq!(item_hits[0].title, "临时备忘录");

        let outcome = module
            .execute(ACTION_OPEN, Payload::Empty, &test_ctx())
            .unwrap();
        match outcome {
            ActionOutcome::OpenSurface(surface) => {
                assert_eq!(surface.module_id, "builtin.stash");
                assert_eq!(surface.surface_id, "stash.main");
            }
            other => panic!("expected OpenSurface, got {other:?}"),
        }

        let copy_outcome = module
            .execute(
                &format!("stash.copy_text::{}", item.id),
                Payload::Empty,
                &test_ctx(),
            )
            .unwrap();
        assert!(matches!(copy_outcome, ActionOutcome::CopyToClipboard(ref s) if s == "临时备忘录"));

        let file = make_temp_file("action_file");
        let file_item = handle.add_file(file.clone(), Some(0));
        let path_outcome = module
            .execute(
                &format!("stash.copy_path::{}", file_item.id),
                Payload::Empty,
                &test_ctx(),
            )
            .unwrap();
        assert!(
            matches!(path_outcome, ActionOutcome::CopyToClipboard(ref s) if s == &file.to_string_lossy().into_owned())
        );

        let arg_hits = module.query(&QueryContext {
            raw_input: "stash action_file".into(),
            clipboard: None,
        });
        assert!(arg_hits.iter().any(|h| h.id == ACTION_OPEN));
        assert!(arg_hits.iter().any(|h| h.title == "action_file.txt"));

        let surface = module
            .open_surface(SURFACE_MAIN_ID, None, &test_ctx())
            .unwrap();
        assert_eq!(surface.module_id, MODULE_ID);
        assert_eq!(surface.surface_id, SURFACE_MAIN_ID);
        assert!(matches!(surface.spec, UiSurfaceSpec::DropGrid { ref items } if items.len() == 2));
        assert!(module.open_surface("unknown", None, &test_ctx()).is_err());

        let rm_outcome = module
            .execute(
                &format!("stash.remove::{}", file_item.id),
                Payload::Empty,
                &test_ctx(),
            )
            .unwrap();
        assert!(matches!(rm_outcome, ActionOutcome::StatusHint(_)));
        assert!(file.exists());

        let clear_outcome = module
            .execute(ACTION_CLEAR, Payload::Empty, &test_ctx())
            .unwrap();
        assert!(matches!(clear_outcome, ActionOutcome::StatusHint(_)));
        assert!(handle.list_active().is_empty());
        assert!(file.exists());

        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn duplicate_file_refreshes_and_edge_persists() {
        let storage = test_storage();
        let handle = StashHandle::new(storage.clone());
        assert_eq!(handle.edge(), DesktopEdge::Right);
        let v0 = handle.version();
        handle.set_edge(DesktopEdge::Left);
        assert_eq!(handle.edge(), DesktopEdge::Left);
        assert!(handle.version() > v0);

        let handle2 = StashHandle::new(storage);
        assert_eq!(handle2.edge(), DesktopEdge::Left);

        let file = make_temp_file("dedupe_target");
        let first = handle2.add_file_at(file.clone(), Some(5_000), 100);
        let _other = handle2.add_text_at("other".into(), Some(0), 200);
        let v1 = handle2.version();
        let second = handle2.add_file_at(file.clone(), Some(9_000), 300);
        assert_eq!(first.id, second.id);
        assert_eq!(second.created_at_ms, 300);
        assert_eq!(second.expires_at_ms, 9_300);
        assert!(handle2.version() > v1);
        let active = handle2.list_active_at(350);
        assert_eq!(active.len(), 2);
        assert_eq!(active[0].id, first.id);

        let _ = std::fs::remove_dir_all(file.parent().unwrap());
    }

    #[test]
    fn drag_paths_rejects_missing_or_text_only_ids() {
        let handle = StashHandle::new(test_storage());
        let text = handle.add_text("only text".into(), Some(0));
        let err = handle.drag_paths(0, &[text.id]).unwrap_err();
        assert!(err.contains("没有可拖出的有效文件"));
    }
}
