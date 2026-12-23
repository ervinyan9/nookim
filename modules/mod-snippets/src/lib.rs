pub mod template;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use nookim_kernel::ScopedStorage;
use nookim_platform::create_platform_hal;
use nookim_sdk::{
    Action, ActionOutcome, ListRow, MasterDetailData, McpExposurePolicy, ModuleContext,
    ModuleError, ModuleManifest, ModuleResult, NookimModule, Payload, PreviewContent,
    QueryContext, QueryHit, RowSignal, SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};
use serde::{Deserialize, Serialize};

pub use template::{expand_template, expand_template_at};

pub const MODULE_ID: &str = "builtin.snippets";
pub const STORAGE_KEY_ITEMS: &str = "items_v1";
pub const SURFACE_ID_MAIN: &str = "snippets.main";
pub const ACTION_ID_OPEN: &str = "snippets.open";
pub const ACTION_ID_EXPAND: &str = "snippets.expand";

type ClipboardReader = Arc<dyn Fn() -> String + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnippetItem {
    pub id: String,
    pub title: String,
    pub trigger: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

fn default_snippets() -> Vec<SnippetItem> {
    vec![
        SnippetItem {
            id: "default.date".into(),
            title: "当前日期".into(),
            trigger: ";date".into(),
            body: "{{date}}".into(),
            tags: vec!["日期".into(), "date".into()],
        },
        SnippetItem {
            id: "default.mail".into(),
            title: "常用邮箱".into(),
            trigger: ";mail".into(),
            body: "you@example.com".into(),
            tags: vec!["邮箱".into(), "email".into()],
        },
        SnippetItem {
            id: "default.hi".into(),
            title: "问候语".into(),
            trigger: ";hi".into(),
            body: "你好，这是我在 {{datetime}} 的回复。".into(),
            tags: vec!["招呼".into(), "greeting".into()],
        },
    ]
}

#[derive(Clone)]
pub struct SnippetsHandle {
    storage: Arc<ScopedStorage>,
    items: Arc<RwLock<Vec<SnippetItem>>>,
    version: Arc<AtomicU64>,
}

impl SnippetsHandle {
    pub fn new(storage: Arc<ScopedStorage>) -> Self {
        let items = match storage.get_kv(MODULE_ID, STORAGE_KEY_ITEMS) {
            Ok(Some(raw)) => serde_json::from_str::<Vec<SnippetItem>>(&raw).unwrap_or_default(),
            Ok(None) => {
                let seeded = default_snippets();
                if let Ok(json) = serde_json::to_string(&seeded) {
                    let _ = storage.put_kv(MODULE_ID, STORAGE_KEY_ITEMS, &json);
                }
                seeded
            }
            Err(_) => Vec::new(),
        };
        Self {
            storage,
            items: Arc::new(RwLock::new(items)),
            version: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn list(&self) -> Vec<SnippetItem> {
        self.items.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn get(&self, id: &str) -> Option<SnippetItem> {
        self.items
            .read()
            .ok()?
            .iter()
            .find(|item| item.id == id)
            .cloned()
    }

    pub fn upsert(&self, item: SnippetItem) {
        let snapshot = {
            let Ok(mut guard) = self.items.write() else {
                return;
            };
            if let Some(existing) = guard.iter_mut().find(|cur| cur.id == item.id) {
                *existing = item;
            } else {
                guard.push(item);
            }
            guard.clone()
        };
        self.persist(&snapshot);
    }

    pub fn delete(&self, id: &str) -> bool {
        let snapshot = {
            let Ok(mut guard) = self.items.write() else {
                return false;
            };
            let before = guard.len();
            guard.retain(|item| item.id != id);
            if guard.len() == before {
                return false;
            }
            guard.clone()
        };
        self.persist(&snapshot);
        true
    }

    pub fn search(&self, query: &str) -> Vec<SnippetItem> {
        self.search_ranked(query)
            .into_iter()
            .map(|(item, _)| item)
            .collect()
    }

    pub fn expand_item(&self, id: &str, clipboard: &str) -> Option<String> {
        let item = self.get(id)?;
        Some(expand_template(&item.body, clipboard))
    }

    pub fn build_main_surface(&self) -> UiSurfaceHandle {
        let items = self.list();
        let preview = items
            .first()
            .map(|first| PreviewContent::PlainText(first.body.clone()));
        let rows = items
            .into_iter()
            .map(|item| {
                let meta = if item.trigger.is_empty() {
                    if item.tags.is_empty() {
                        None
                    } else {
                        Some(item.tags.join(" · "))
                    }
                } else {
                    Some(item.trigger)
                };
                ListRow {
                    id: item.id,
                    icon: "copy".into(),
                    title: item.title,
                    meta,
                    shortcut: None,
                    signal: RowSignal::None,
                }
            })
            .collect();

        UiSurfaceHandle::new(
            MODULE_ID,
            SURFACE_ID_MAIN,
            UiSurfaceSpec::MasterDetail(MasterDetailData {
                rows,
                selected_index: 0,
                preview,
            }),
        )
    }

    fn search_ranked(&self, query: &str) -> Vec<(SnippetItem, u8)> {
        let q = query.trim();
        let items = self.list();
        if q.is_empty() {
            return items.into_iter().map(|item| (item, 0)).collect();
        }
        let q_lower = q.to_lowercase();
        let mut ranked: Vec<(u8, usize, SnippetItem)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(idx, item)| match_rank(&item, &q_lower).map(|rank| (rank, idx, item)))
            .collect();
        ranked.sort_by_key(|(rank, idx, _)| (*rank, *idx));
        ranked
            .into_iter()
            .map(|(rank, _, item)| (item, rank))
            .collect()
    }

    fn find_by_key(&self, key: &str) -> Option<SnippetItem> {
        let guard = self.items.read().ok()?;
        guard
            .iter()
            .find(|item| item.id == key)
            .or_else(|| guard.iter().find(|item| item.trigger == key))
            .or_else(|| guard.iter().find(|item| item.title == key))
            .cloned()
    }

    fn persist(&self, items: &[SnippetItem]) {
        if let Ok(json) = serde_json::to_string(items) {
            let _ = self.storage.put_kv(MODULE_ID, STORAGE_KEY_ITEMS, &json);
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

fn match_rank(item: &SnippetItem, q_lower: &str) -> Option<u8> {
    let trigger_lower = item.trigger.to_lowercase();
    if !trigger_lower.is_empty() {
        if trigger_lower == q_lower {
            return Some(0);
        }
        if trigger_lower.starts_with(q_lower) {
            return Some(1);
        }
        if trigger_lower.contains(q_lower) {
            return Some(2);
        }
    }
    let title_lower = item.title.to_lowercase();
    if title_lower.starts_with(q_lower) {
        return Some(3);
    }
    if title_lower.contains(q_lower) {
        return Some(4);
    }
    if item
        .tags
        .iter()
        .any(|tag| tag.to_lowercase().contains(q_lower))
    {
        return Some(5);
    }
    if item.body.to_lowercase().contains(q_lower) {
        return Some(6);
    }
    None
}

fn rank_to_score(rank: u8, has_semicolon_prefix: bool) -> u32 {
    match rank {
        0 => 1000,
        1 if has_semicolon_prefix => 900,
        1 => 760,
        2 => 640,
        3 => 560,
        4 => 500,
        5 => 420,
        _ => 320,
    }
}

fn make_preview_line(text: &str) -> String {
    let collapsed = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= 48 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn build_open_hit(count: usize) -> QueryHit {
    QueryHit {
        module_id: MODULE_ID.into(),
        id: ACTION_ID_OPEN.into(),
        icon: "copy".into(),
        icon_image: None,
        title: "常用语".into(),
        meta: Some(format!("{count} 条模板")),
        inline_answer: None,
        score: 820,
        signal: RowSignal::None,
        primary_action: Action {
            id: ACTION_ID_OPEN.into(),
            label: "打开管理".into(),
            icon: "open".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: Vec::new(),
    }
}

fn build_snippet_hit(item: &SnippetItem, score: u32) -> QueryHit {
    let preview = make_preview_line(&item.body);
    let meta = match (item.trigger.is_empty(), preview.is_empty()) {
        (false, false) => Some(format!("{} · {preview}", item.trigger)),
        (false, true) => Some(item.trigger.clone()),
        (true, false) => Some(preview),
        (true, true) => None,
    };
    QueryHit {
        module_id: MODULE_ID.into(),
        id: item.id.clone(),
        icon: "copy".into(),
        icon_image: None,
        title: item.title.clone(),
        meta,
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: ACTION_ID_EXPAND.into(),
            label: "展开并粘贴".into(),
            icon: "clipboard".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![Action {
            id: ACTION_ID_OPEN.into(),
            label: "管理常用语".into(),
            icon: "open".into(),
            shortcut: None,
            requires_confirmation: false,
        }],
    }
}

fn extract_expand_key(payload: Payload) -> Option<String> {
    match payload {
        Payload::Text(s) if !s.trim().is_empty() => Some(s),
        Payload::Json(v) => v
            .get("id")
            .and_then(|val| val.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

fn read_system_clipboard() -> String {
    create_platform_hal()
        .read_clipboard_text()
        .ok()
        .flatten()
        .unwrap_or_default()
}

pub struct SnippetsModule {
    manifest: ModuleManifest,
    handle: SnippetsHandle,
    clipboard_reader: ClipboardReader,
}

impl SnippetsModule {
    pub fn new(handle: SnippetsHandle) -> Self {
        Self::with_clipboard_reader(handle, read_system_clipboard)
    }

    pub fn with_clipboard_reader(
        handle: SnippetsHandle,
        reader: impl Fn() -> String + Send + Sync + 'static,
    ) -> Self {
        Self {
            manifest: ModuleManifest {
                id: MODULE_ID,
                name: "常用语",
                icon: "copy",
                triggers: &["snip", "常用语", ";"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle,
            clipboard_reader: Arc::new(reader),
        }
    }

    pub fn handle(&self) -> &SnippetsHandle {
        &self.handle
    }
}

impl NookimModule for SnippetsModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let raw = input.raw_input.trim();
        if raw.is_empty() {
            return Vec::new();
        }
        let lower = raw.to_lowercase();
        let is_open_trigger = lower == "snip"
            || raw == "常用语"
            || lower.starts_with("snip ")
            || raw.starts_with("常用语 ");

        if is_open_trigger {
            let count = self.handle.list().len();
            let mut hits = vec![build_open_hit(count)];
            let filter = raw
                .split_once(char::is_whitespace)
                .map(|(_, rest)| rest.trim())
                .unwrap_or_default();
            let has_semi = filter.starts_with(';');
            for (item, rank) in self.handle.search_ranked(filter) {
                let score = rank_to_score(rank, has_semi).min(800);
                hits.push(build_snippet_hit(&item, score));
            }
            return hits;
        }

        let has_semi = raw.starts_with(';');
        self.handle
            .search_ranked(raw)
            .into_iter()
            .map(|(item, rank)| build_snippet_hit(&item, rank_to_score(rank, has_semi)))
            .collect()
    }

    fn open_surface(
        &self,
        entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        if entry_id.is_empty() || entry_id == SURFACE_ID_MAIN || entry_id == ACTION_ID_OPEN {
            Ok(self.handle.build_main_surface())
        } else {
            Err(ModuleError::Execution(format!("不支持的视图: {entry_id}")))
        }
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if action_id == ACTION_ID_OPEN {
            return Ok(ActionOutcome::OpenSurface(self.handle.build_main_surface()));
        }
        let key = if action_id == ACTION_ID_EXPAND {
            extract_expand_key(payload)
                .ok_or_else(|| ModuleError::InvalidPayload("缺少常用语 ID".into()))?
        } else if let Some(id) = action_id.strip_prefix("snippets.expand::") {
            id.to_string()
        } else {
            return Err(ModuleError::InvalidPayload(format!(
                "未知动作: {action_id}"
            )));
        };

        let item = self
            .handle
            .find_by_key(&key)
            .ok_or_else(|| ModuleError::Execution(format!("未找到常用语: {key}")))?;
        let clipboard = (self.clipboard_reader)();
        let expanded = expand_template(&item.body, &clipboard);
        Ok(ActionOutcome::AutoPaste(expanded))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use nookim_sdk::PermissionReport;

    use super::*;

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: MODULE_ID.into(),
            data_dir: PathBuf::from("/tmp/nookim-snippets-test"),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: nookim_sdk::TargetPrivilege::Unknown,
            },
        }
    }

    fn query_ctx(input: &str) -> QueryContext {
        QueryContext {
            raw_input: input.into(),
            clipboard: None,
        }
    }

    #[test]
    fn seeds_defaults_only_when_key_absent_and_stays_empty_after_delete_all() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = SnippetsHandle::new(storage.clone());
        let seeded = handle.list();
        assert_eq!(seeded.len(), 3);
        let triggers: Vec<&str> = seeded.iter().map(|i| i.trigger.as_str()).collect();
        assert_eq!(triggers, vec![";date", ";mail", ";hi"]);

        for item in seeded {
            assert!(handle.delete(&item.id));
        }
        assert!(handle.list().is_empty());

        let reloaded = SnippetsHandle::new(storage.clone());
        assert!(reloaded.list().is_empty());
        assert_eq!(
            storage.get_kv(MODULE_ID, STORAGE_KEY_ITEMS).unwrap(),
            Some("[]".into())
        );
    }

    #[test]
    fn crud_persists_across_handles_in_scoped_storage() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = SnippetsHandle::new(storage.clone());
        let initial_ver = handle.version();

        handle.upsert(SnippetItem {
            id: "custom.sig".into(),
            title: "邮件签名".into(),
            trigger: ";sig".into(),
            body: "祝好，\nNookim".into(),
            tags: vec!["工作".into()],
        });
        assert!(handle.version() > initial_ver);

        handle.upsert(SnippetItem {
            id: "custom.sig".into(),
            title: "工作签名".into(),
            trigger: ";sig".into(),
            body: "此致，\n{{clipboard}}".into(),
            tags: vec!["工作".into(), "mail".into()],
        });

        let reloaded = SnippetsHandle::new(storage);
        let sig = reloaded.get("custom.sig").unwrap();
        assert_eq!(sig.title, "工作签名");
        assert_eq!(reloaded.list().len(), 4);
        assert_eq!(
            reloaded.expand_item("custom.sig", "Ervin").as_deref(),
            Some("此致，\nErvin")
        );
        assert!(!reloaded.delete("nonexistent"));
        assert!(reloaded.delete("custom.sig"));
        assert_eq!(reloaded.list().len(), 3);
    }

    #[test]
    fn search_prioritizes_exact_trigger_then_prefix_then_title_tags_body() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = SnippetsHandle::new(storage);
        handle.upsert(SnippetItem {
            id: "a.body".into(),
            title: "普通记录".into(),
            trigger: ";note".into(),
            body: "包含 ;da 关键字".into(),
            tags: vec![],
        });
        handle.upsert(SnippetItem {
            id: "b.tag".into(),
            title: "标签命中".into(),
            trigger: ";tg".into(),
            body: "内容".into(),
            tags: vec![";DA".into()],
        });
        handle.upsert(SnippetItem {
            id: "c.title".into(),
            title: "标题 ;da 测试".into(),
            trigger: ";tt".into(),
            body: "内容".into(),
            tags: vec![],
        });
        handle.upsert(SnippetItem {
            id: "d.prefix".into(),
            title: "前缀命中".into(),
            trigger: ";date_full".into(),
            body: "{{datetime}}".into(),
            tags: vec![],
        });
        handle.upsert(SnippetItem {
            id: "e.exact".into(),
            title: "精确命中".into(),
            trigger: ";DA".into(),
            body: "exact".into(),
            tags: vec![],
        });

        let ids: Vec<String> = handle
            .search(";da")
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(
            ids,
            vec!["e.exact", "default.date", "d.prefix", "c.title", "b.tag", "a.body"]
        );
    }

    #[test]
    fn module_manifest_and_query_and_execute_contracts() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = SnippetsHandle::new(storage);
        handle.upsert(SnippetItem {
            id: "custom.paste".into(),
            title: "引用剪贴板".into(),
            trigger: ";clip".into(),
            body: "引用: {{clipboard}}".into(),
            tags: vec!["粘贴".into()],
        });
        let module = SnippetsModule::with_clipboard_reader(handle, || "https://nookim.dev".into());
        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.snippets");
        assert_eq!(manifest.name, "常用语");
        assert_eq!(manifest.triggers, &["snip", "常用语", ";"]);
        assert!(manifest.default_enabled);
        assert!(!manifest.core_locked);
        assert_eq!(manifest.supported_os, SupportedOs::All);

        assert!(module.query(&query_ctx("")).is_empty());

        let open_hits = module.query(&query_ctx("snip"));
        assert!(open_hits.iter().any(|h| h.primary_action.id == "snippets.open"));

        let zh_open_hits = module.query(&query_ctx("常用语"));
        assert!(zh_open_hits.iter().any(|h| h.primary_action.id == "snippets.open"));

        let exact_hits = module.query(&query_ctx(";date"));
        assert_eq!(exact_hits[0].id, "default.date");
        assert_eq!(exact_hits[0].primary_action.id, "snippets.expand");
        assert!(exact_hits[0].score > open_hits[0].score);

        let tag_hits = module.query(&query_ctx("粘贴"));
        assert_eq!(tag_hits.len(), 1);
        assert_eq!(tag_hits[0].id, "custom.paste");

        let ctx = test_ctx();
        let opened = module
            .execute("snippets.open", Payload::Empty, &ctx)
            .unwrap();
        match opened {
            ActionOutcome::OpenSurface(surface) => {
                assert_eq!(surface.module_id, "builtin.snippets");
                assert_eq!(surface.surface_id, "snippets.main");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        let pasted = module
            .execute("snippets.expand", Payload::Text("custom.paste".into()), &ctx)
            .unwrap();
        match pasted {
            ActionOutcome::AutoPaste(text) => assert_eq!(text, "引用: https://nookim.dev"),
            other => panic!("unexpected outcome: {other:?}"),
        }

        let pasted_json = module
            .execute(
                "snippets.expand",
                Payload::Json(serde_json::json!({ "id": "custom.paste" })),
                &ctx,
            )
            .unwrap();
        assert!(matches!(pasted_json, ActionOutcome::AutoPaste(t) if t == "引用: https://nookim.dev"));

        let pasted_by_title = module
            .execute("snippets.expand", Payload::Text("引用剪贴板".into()), &ctx)
            .unwrap();
        assert!(matches!(pasted_by_title, ActionOutcome::AutoPaste(t) if t == "引用: https://nookim.dev"));

        assert!(
            module
                .execute("snippets.expand", Payload::Text("missing".into()), &ctx)
                .is_err()
        );
    }
}
