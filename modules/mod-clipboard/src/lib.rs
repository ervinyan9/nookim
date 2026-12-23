pub mod smart;
pub mod store;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use nookim_platform::create_platform_hal;
use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleManifest, ModuleResult,
    NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs, UiSurfaceHandle,
    UiSurfaceSpec,
};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::smart::{
    ClipboardKind, format_json_compact, format_json_pretty, looks_like_secret,
    parse_and_convert_color, parse_unix_timestamp,
};
use crate::store::{ClipboardRecord, ClipboardStore, fnv1a_64};

const SMART_SUGGEST_WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct FreshSuggestion {
    pub record: ClipboardRecord,
    pub captured_at: Instant,
}

#[derive(Default)]
struct ClipboardSharedState {
    store: Option<Arc<ClipboardStore>>,
    images_dir: Option<PathBuf>,
    fresh: Option<FreshSuggestion>,
    smart_suggest_enabled: bool,
    excluded_apps: Vec<String>,
}

/// 线程安全剪贴板控制器：供 GPUI 剪贴板 MasterDetail 子视图与设置中心调用。
#[derive(Clone)]
pub struct ClipboardHandle {
    state: Arc<RwLock<ClipboardSharedState>>,
    version: Arc<AtomicU64>,
    watcher_started: Arc<AtomicBool>,
    watcher_stop: Arc<AtomicBool>,
    /// 记录由桌角自身回贴/复制触发的文本，避免自己刚复制的内容被当作外部新鲜秒荐重复提示。
    last_self_copy: Arc<Mutex<Option<String>>>,
    last_self_image_path: Arc<Mutex<Option<PathBuf>>>,
}

impl ClipboardHandle {
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn records(&self, filter: &str) -> Vec<ClipboardRecord> {
        let store = self.state.read().ok().and_then(|s| s.store.clone());
        match store {
            Some(st) => st.list(filter, 120),
            None => Vec::new(),
        }
    }

    pub fn count(&self) -> usize {
        self.state
            .read()
            .ok()
            .and_then(|s| s.store.as_ref().map(|st| st.count()))
            .unwrap_or(0)
    }

    pub fn toggle_pin(&self, id: i64) -> Option<bool> {
        let store = self.state.read().ok().and_then(|s| s.store.clone())?;
        let res = store.toggle_pin(id);
        self.version.fetch_add(1, Ordering::Relaxed);
        res
    }

    pub fn delete(&self, id: i64) {
        if let Some(store) = self.state.read().ok().and_then(|s| s.store.clone()) {
            store.delete(id);
        }
        if let Ok(mut st) = self.state.write()
            && st.fresh.as_ref().is_some_and(|f| f.record.id == id)
        {
            st.fresh = None;
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn clear_unpinned(&self) {
        if let Some(store) = self.state.read().ok().and_then(|s| s.store.clone()) {
            store.clear_unpinned();
        }
        if let Ok(mut st) = self.state.write() {
            st.fresh = None;
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_smart_suggest_enabled(&self, enabled: bool) {
        if let Ok(mut st) = self.state.write() {
            st.smart_suggest_enabled = enabled;
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_excluded_apps(&self, apps: Vec<String>) {
        if let Ok(mut st) = self.state.write() {
            st.excluded_apps = apps
                .into_iter()
                .map(|a| a.trim().to_ascii_lowercase())
                .filter(|a| !a.is_empty())
                .collect();
        }
    }

    pub fn mark_self_copied(&self, text: &str) {
        if let Ok(mut guard) = self.last_self_copy.lock() {
            *guard = Some(text.to_string());
        }
    }

    pub fn mark_self_copied_image(&self, path: &Path) {
        if let Ok(mut guard) = self.last_self_image_path.lock() {
            *guard = Some(path.to_path_buf());
        }
    }

    pub fn fresh_record(&self) -> Option<ClipboardRecord> {
        let st = self.state.read().ok()?;
        if !st.smart_suggest_enabled {
            return None;
        }
        let fresh = st.fresh.as_ref()?;
        if fresh.captured_at.elapsed() < SMART_SUGGEST_WINDOW {
            Some(fresh.record.clone())
        } else {
            None
        }
    }

    pub fn fresh_suggestion_hit(&self) -> Option<QueryHit> {
        let st = self.state.read().ok()?;
        if !st.smart_suggest_enabled {
            return None;
        }
        let fresh = st.fresh.as_ref()?;
        if fresh.captured_at.elapsed() > SMART_SUGGEST_WINDOW {
            return None;
        }
        build_smart_suggestion_hit("builtin.clipboard", &fresh.record)
    }

    fn ingest_external_text(&self, text: &str, source_app: &str) {
        if text.trim().is_empty() || looks_like_secret(text) {
            return;
        }
        if let Ok(mut last) = self.last_self_copy.lock()
            && last.as_deref() == Some(text)
        {
            *last = None;
            return;
        }

        let (store, is_excluded) = {
            let Ok(st) = self.state.read() else {
                return;
            };
            let app_lower = source_app.to_ascii_lowercase();
            let excluded = st.excluded_apps.iter().any(|e| e == &app_lower);
            (st.store.clone(), excluded)
        };
        if is_excluded {
            return;
        }

        let Some(store) = store else {
            return;
        };
        if let Ok(Some(record)) = store.record_text(text, source_app) {
            if let Ok(mut st) = self.state.write() {
                if record.kind != ClipboardKind::PlainText {
                    st.fresh = Some(FreshSuggestion {
                        record,
                        captured_at: Instant::now(),
                    });
                } else {
                    st.fresh = None;
                }
            }
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn ingest_external_image(
        &self,
        png_bytes: &[u8],
        width: u32,
        height: u32,
        source_app: &str,
    ) {
        if png_bytes.is_empty() || width == 0 || height == 0 {
            return;
        }

        let (store, images_dir, is_excluded) = {
            let Ok(st) = self.state.read() else {
                return;
            };
            let app_lower = source_app.to_ascii_lowercase();
            let excluded = st.excluded_apps.iter().any(|e| e == &app_lower);
            (st.store.clone(), st.images_dir.clone(), excluded)
        };
        if is_excluded {
            return;
        }

        let (Some(store), Some(images_dir)) = (store, images_dir) else {
            return;
        };

        let hash = fnv1a_64(png_bytes);
        let expected_name = format!("{hash:016x}.png");
        let expected_path = images_dir.join(&expected_name);
        if let Ok(mut last_img) = self.last_self_image_path.lock()
            && let Some(marked_path) = last_img.take()
        {
            let same_path_or_hash = marked_path == expected_path
                || marked_path.file_name().and_then(|n| n.to_str()) == Some(expected_name.as_str())
                || std::fs::read(&marked_path)
                    .map(|bytes| fnv1a_64(&bytes) == hash)
                    .unwrap_or(false);
            if same_path_or_hash {
                return;
            }
        }

        let display_app = if source_app.trim().is_empty()
            || source_app.to_ascii_lowercase().contains("nookim")
        {
            "桌角截屏"
        } else {
            source_app
        };

        if let Ok(Some(_record)) =
            store.record_image(png_bytes, width, height, display_app, &images_dir)
        {
            if let Ok(mut st) = self.state.write() {
                st.fresh = None;
            }
            self.version.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn ensure_watcher_started(&self) {
        if self.watcher_started.swap(true, Ordering::SeqCst) {
            return;
        }
        self.watcher_stop.store(false, Ordering::SeqCst);
        let handle = self.clone();
        let stop = self.watcher_stop.clone();

        let _ = thread::Builder::new()
            .name("nookim-clipboard-watch".into())
            .spawn(move || {
                let hal = create_platform_hal();
                let mut last_seq = nookim_platform::clipboard_sequence_number();
                let mut last_text: Option<String> = None;

                let source_app_name = || {
                    nookim_platform::clipboard_owner_app_name()
                        .unwrap_or_else(|| hal.snapshot_frontmost_window().app_name)
                };

                if handle.count() == 0 {
                    if let Ok(Some(text)) = hal.read_clipboard_text()
                        && !text.trim().is_empty()
                    {
                        last_text = Some(text.clone());
                        let source_app = source_app_name();
                        handle.ingest_external_text(&text, &source_app);
                    } else if let Ok(Some(img)) = nookim_platform::read_clipboard_image() {
                        last_text = None;
                        let source_app = source_app_name();
                        handle.ingest_external_image(
                            &img.png_bytes,
                            img.width,
                            img.height,
                            &source_app,
                        );
                    }
                    last_seq = nookim_platform::clipboard_sequence_number();
                }

                while !stop.load(Ordering::Relaxed) {
                    let seq = nookim_platform::clipboard_sequence_number();
                    if seq != last_seq {
                        last_seq = seq;
                        if let Ok(Some(text)) = hal.read_clipboard_text()
                            && !text.trim().is_empty()
                        {
                            if last_text.as_deref() != Some(text.as_str()) {
                                last_text = Some(text.clone());
                                let source_app = source_app_name();
                                handle.ingest_external_text(&text, &source_app);
                            }
                        } else if let Ok(Some(img)) = nookim_platform::read_clipboard_image() {
                            last_text = None;
                            let source_app = source_app_name();
                            handle.ingest_external_image(
                                &img.png_bytes,
                                img.width,
                                img.height,
                                &source_app,
                            );
                        }
                    }
                    thread::sleep(Duration::from_millis(320));
                }
            });
    }
}

pub struct ClipboardModule {
    manifest: ModuleManifest,
    handle: ClipboardHandle,
}

impl ClipboardModule {
    pub fn new(
        smart_suggest_enabled: bool,
        excluded_apps: Vec<String>,
    ) -> (Self, ClipboardHandle) {
        let state = Arc::new(RwLock::new(ClipboardSharedState {
            store: None,
            images_dir: None,
            fresh: None,
            smart_suggest_enabled,
            excluded_apps: excluded_apps
                .into_iter()
                .map(|a| a.trim().to_ascii_lowercase())
                .filter(|a| !a.is_empty())
                .collect(),
        }));
        let handle = ClipboardHandle {
            state,
            version: Arc::new(AtomicU64::new(0)),
            watcher_started: Arc::new(AtomicBool::new(false)),
            watcher_stop: Arc::new(AtomicBool::new(false)),
            last_self_copy: Arc::new(Mutex::new(None)),
            last_self_image_path: Arc::new(Mutex::new(None)),
        };
        let module = Self {
            manifest: ModuleManifest {
                id: "builtin.clipboard",
                name: "剪贴板与智能秒荐",
                icon: "clipboard",
                triggers: &["cb", "clip", "剪贴板", "jtb"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle: handle.clone(),
        };
        (module, handle)
    }
}

impl NookimModule for ClipboardModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn on_enable(&self, ctx: &ModuleContext) -> ModuleResult<()> {
        let db_path = ctx.data_dir.join("history.db");
        let store = ClipboardStore::open_file(&db_path)
            .map_err(|e| nookim_sdk::ModuleError::Execution(e.to_string()))?;
        if let Ok(mut st) = self.handle.state.write() {
            st.store = Some(Arc::new(store));
            st.images_dir = Some(ctx.data_dir.join("images"));
        }
        self.handle.ensure_watcher_started();
        self.handle.version.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn on_disable(&self) -> ModuleResult<()> {
        self.handle.watcher_stop.store(true, Ordering::SeqCst);
        self.handle.watcher_started.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim();
        let mut hits = Vec::new();

        // 冻结契约 3：空态且剪贴板 30 秒内有高置信度结构化内容时，顶部展示 1 条秒荐
        if q.is_empty() {
            if let Some(suggest) = self.handle.fresh_suggestion_hit() {
                hits.push(suggest);
            }
            return hits;
        }

        if matches_clipboard_trigger(q) {
            let count = self.handle.count();
            hits.push(QueryHit {
                module_id: self.manifest.id.into(),
                id: "clipboard.open".into(),
                icon: "clipboard".into(),
                icon_image: None,
                title: "剪贴板历史".into(),
                meta: Some(format!("{count} 条记录 · 回车进入")),
                inline_answer: None,
                score: 940,
                signal: RowSignal::None,
                primary_action: Action {
                    id: "open_clipboard_view".into(),
                    label: "进入剪贴板".into(),
                    icon: "clipboard".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
        }

        hits
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "open_clipboard_view" => Ok(ActionOutcome::OpenSurface(UiSurfaceHandle::new(
                self.manifest.id,
                "clipboard.history",
                UiSurfaceSpec::MasterDetail(nookim_sdk::MasterDetailData {
                    rows: Vec::new(),
                    selected_index: 0,
                    preview: None,
                }),
            ))),
            "suggest.json_pretty" => {
                let text = self.latest_fresh_content();
                if let Some(pretty) = text.as_deref().and_then(format_json_pretty) {
                    self.handle.mark_self_copied(&pretty);
                    Ok(ActionOutcome::AutoPaste(pretty))
                } else {
                    Ok(ActionOutcome::StatusHint("JSON 格式无效".into()))
                }
            }
            "suggest.json_compact" => {
                let text = self.latest_fresh_content();
                if let Some(compact) = text.as_deref().and_then(format_json_compact) {
                    self.handle.mark_self_copied(&compact);
                    Ok(ActionOutcome::AutoPaste(compact))
                } else {
                    Ok(ActionOutcome::StatusHint("JSON 格式无效".into()))
                }
            }
            "suggest.timestamp" => {
                let text = self.latest_fresh_content();
                if let Some((_, formatted)) = text.as_deref().and_then(parse_unix_timestamp) {
                    self.handle.mark_self_copied(&formatted);
                    Ok(ActionOutcome::AutoPaste(formatted))
                } else {
                    Ok(ActionOutcome::StatusHint("时间戳解析失败".into()))
                }
            }
            "suggest.open_url" => {
                if let Some(url) = self.latest_fresh_content() {
                    Ok(ActionOutcome::OpenExternalUrl(url.trim().to_string()))
                } else {
                    Ok(ActionOutcome::Done)
                }
            }
            "suggest.color" => {
                let text = self.latest_fresh_content();
                if let Some((_, converted)) = text.as_deref().and_then(parse_and_convert_color) {
                    self.handle.mark_self_copied(&converted);
                    Ok(ActionOutcome::AutoPaste(converted))
                } else {
                    Ok(ActionOutcome::StatusHint("色值解析失败".into()))
                }
            }
            _ => Ok(ActionOutcome::Done),
        }
    }
}

impl ClipboardModule {
    fn latest_fresh_content(&self) -> Option<String> {
        self.handle
            .state
            .read()
            .ok()
            .and_then(|s| s.fresh.as_ref().map(|f| f.record.content.clone()))
    }
}

fn matches_clipboard_trigger(raw: &str) -> bool {
    let q = raw.trim();
    if q.is_empty() {
        return false;
    }
    let ql = q.to_ascii_lowercase();
    // 单字母不抢占普通应用搜索；2 字及以上支持中英文、全拼、简拼模糊命中（jt / jtb / jtls / jtbls / cb / clip / 剪贴）
    if q.chars().count() < 2 {
        return false;
    }
    const ALIASES: &[&str] = &[
        "剪贴板历史",
        "jiantiebanlishi",
        "jtbls",
        "jtls",
        "jtb",
        "jt",
        "cb",
        "clipboard",
    ];
    if ALIASES
        .iter()
        .any(|a| a.starts_with(&ql) || a.contains(q))
    {
        return true;
    }

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    for &key in ALIASES {
        buf.clear();
        if let Some(score) = pattern.score(Utf32Str::new(key, &mut buf), &mut matcher)
            && score >= 45
        {
            return true;
        }
    }
    false
}

fn build_smart_suggestion_hit(module_id: &str, rec: &ClipboardRecord) -> Option<QueryHit> {
    match rec.kind {
        ClipboardKind::Json => Some(QueryHit {
            module_id: module_id.into(),
            id: "clip.suggest.json".into(),
            icon: "clipboard".into(),
            icon_image: None,
            title: "格式化剪贴板 JSON".into(),
            meta: Some(format!("30s 秒荐 · {}", rec.preview_line)),
            inline_answer: None,
            score: 990,
            signal: RowSignal::Ok,
            primary_action: Action {
                id: "suggest.json_pretty".into(),
                label: "美化并回贴".into(),
                icon: "clipboard".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: vec![Action {
                id: "suggest.json_compact".into(),
                label: "压缩为单行并回贴".into(),
                icon: "copy".into(),
                shortcut: None,
                requires_confirmation: false,
            }],
        }),
        ClipboardKind::Timestamp => {
            let (_, readable) = parse_unix_timestamp(&rec.content)?;
            Some(QueryHit {
                module_id: module_id.into(),
                id: "clip.suggest.ts".into(),
                icon: "clipboard".into(),
                icon_image: None,
                title: format!("时间戳 → {readable}"),
                meta: Some(format!("30s 秒荐 · {}", rec.content.trim())),
                inline_answer: Some(readable),
                score: 990,
                signal: RowSignal::Ok,
                primary_action: Action {
                    id: "suggest.timestamp".into(),
                    label: "回贴时间".into(),
                    icon: "copy".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            })
        }
        ClipboardKind::Url => Some(QueryHit {
            module_id: module_id.into(),
            id: "clip.suggest.url".into(),
            icon: "web".into(),
            icon_image: None,
            title: format!("打开剪贴板链接 · {}", rec.preview_line),
            meta: Some("30s 秒荐 · URL".into()),
            inline_answer: None,
            score: 990,
            signal: RowSignal::Ok,
            primary_action: Action {
                id: "suggest.open_url".into(),
                label: "浏览器打开".into(),
                icon: "web".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: Vec::new(),
        }),
        ClipboardKind::Color => {
            let (source, converted) = parse_and_convert_color(&rec.content)?;
            Some(QueryHit {
                module_id: module_id.into(),
                id: "clip.suggest.color".into(),
                icon: "sparkles".into(),
                icon_image: None,
                title: format!("色值 {source} → {converted}"),
                meta: Some(format!("30s 秒荐 · {}", rec.content.trim())),
                inline_answer: Some(converted),
                score: 990,
                signal: RowSignal::Ok,
                primary_action: Action {
                    id: "suggest.color".into(),
                    label: "回贴转换色值".into(),
                    icon: "copy".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            })
        }
        ClipboardKind::PlainText | ClipboardKind::Image => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_json_timestamp_url_and_blocks_secrets() {
        assert_eq!(
            smart::classify_content(r#"{"name":"nookim","v":1}"#),
            ClipboardKind::Json
        );
        assert_eq!(
            smart::classify_content("1734600000"),
            ClipboardKind::Timestamp
        );
        assert_eq!(
            smart::classify_content("https://github.com/zed-industries/zed"),
            ClipboardKind::Url
        );
        assert!(looks_like_secret("sk-proj-1234567890abcdefghijklmnop"));
        assert!(looks_like_secret("-----BEGIN RSA PRIVATE KEY-----\nabc"));
        assert!(!looks_like_secret("hello world"));

        let (_, readable) = parse_unix_timestamp("1734600000").unwrap();
        assert_eq!(readable, "2024-12-19 17:20:00");
    }

    #[test]
    fn sqlite_store_dedups_pins_and_filters_cleanly() {
        let store = ClipboardStore::open_in_memory().unwrap();
        let r1 = store.record_text("first item", "Code.exe").unwrap().unwrap();
        let _r2 = store
            .record_text(r#"{"hello":true}"#, "chrome.exe")
            .unwrap()
            .unwrap();
        store.toggle_pin(r1.id);

        let all = store.list("", 20);
        assert_eq!(all.len(), 2);
        // 置顶项排在最前
        assert!(all[0].pinned);
        assert_eq!(all[0].content, "first item");

        // 清空未置顶记录后置顶项仍保留
        store.clear_unpinned();
        let after = store.list("", 20);
        assert_eq!(after.len(), 1);
        assert_eq!(after[0].content, "first item");
    }

    #[test]
    fn privacy_excluded_apps_and_secrets_never_enter_history_or_suggestions() {
        let (_module, handle) = ClipboardModule::new(true, vec!["1Password.exe".into()]);
        {
            let mut st = handle.state.write().unwrap();
            st.store = Some(Arc::new(ClipboardStore::open_in_memory().unwrap()));
        }

        handle.ingest_external_text("https://secret.internal", "1Password.exe");
        handle.ingest_external_text("sk-live-1234567890abcdef1234567890", "Code.exe");
        assert_eq!(handle.count(), 0);
        assert!(handle.fresh_suggestion_hit().is_none());

        handle.ingest_external_text(r#"{"ok":1}"#, "Code.exe");
        assert_eq!(handle.count(), 1);
        assert!(handle.fresh_suggestion_hit().is_some());
    }

    #[test]
    fn clipboard_trigger_matches_jt_jtls_jtb_cb_and_chinese() {
        for q in ["jt", "jtls", "jtb", "jtbls", "cb", "clip", "剪贴", "剪贴板"] {
            assert!(
                matches_clipboard_trigger(q),
                "expected query '{q}' to match clipboard"
            );
        }
        assert!(!matches_clipboard_trigger("j"));
        assert!(!matches_clipboard_trigger("chrome"));
    }

    #[test]
    fn parses_and_converts_hex_rgb_rgba_colors_and_rejects_invalid() {
        assert_eq!(ClipboardKind::Color.as_str(), "color");
        assert_eq!(ClipboardKind::from_str_lossy("color"), ClipboardKind::Color);
        assert_eq!(ClipboardKind::Color.badge(), "色值");

        assert_eq!(
            parse_and_convert_color("#06f"),
            Some(("#0066FF".into(), "rgb(0, 102, 255)".into()))
        );
        assert_eq!(
            crate::smart::parse_color_rgba("#06f"),
            Some([0, 102, 255, 255])
        );
        assert_eq!(
            crate::smart::parse_color_rgba("#0066ff80"),
            Some([0, 102, 255, 128])
        );
        assert_eq!(
            crate::smart::color_rgba_to_u32([0, 102, 255, 255]),
            0x0066_FFFF
        );
        assert_eq!(
            parse_and_convert_color("#0066ff80"),
            Some(("#0066FF80".into(), "rgba(0, 102, 255, 0.502)".into()))
        );
        assert_eq!(
            parse_and_convert_color(" #0066ff "),
            Some(("#0066FF".into(), "rgb(0, 102, 255)".into()))
        );
        assert_eq!(
            parse_and_convert_color("rgb(0, 102, 255)"),
            Some(("rgb(0, 102, 255)".into(), "#0066FF".into()))
        );
        assert_eq!(
            parse_and_convert_color("RGBA(255, 102, 0, 0.5)"),
            Some(("rgba(255, 102, 0, 0.5)".into(), "#FF6600".into()))
        );
        assert_eq!(smart::classify_content("#f60"), ClipboardKind::Color);
        assert_eq!(
            smart::classify_content("rgba(12, 34, 56, 1.0)"),
            ClipboardKind::Color
        );

        for invalid in [
            "",
            "#12",
            "#1234",
            "#12345",
            "#1234567",
            "#0066GG",
            "0066FF",
            "rgb(256, 0, 0)",
            "rgb(-1, 0, 0)",
            "rgb(0, 102)",
            "rgb(0, 102, 255, 1)",
            "rgba(0, 102, 255)",
            "rgba(0, 102, 255, 1.5)",
            "rgba(0, 102, 255, -0.1)",
            "rgba(0, 102, 255, .)",
        ] {
            assert_eq!(
                parse_and_convert_color(invalid),
                None,
                "expected '{invalid}' to be rejected"
            );
            assert_ne!(smart::classify_content(invalid), ClipboardKind::Color);
        }
    }

    #[test]
    fn store_list_supports_multi_keyword_filter_and_fuzzy_fallback() {
        let store = ClipboardStore::open_in_memory().unwrap();
        let r1 = store
            .record_text("https://docs.rs/gpui", "Safari")
            .unwrap()
            .unwrap();
        let _r2 = store
            .record_text("https://github.com/zed-industries/zed", "Chrome")
            .unwrap()
            .unwrap();
        let _r3 = store.record_text("#0066FF", "Figma").unwrap().unwrap();
        store.toggle_pin(r1.id);

        // 多关键词联合字面筛选：同时命中 source_app 与 content
        let multi = store.list("chrome https", 20);
        assert_eq!(multi.len(), 1);
        assert_eq!(multi[0].source_app, "Chrome");

        // 多关键词联合筛选：命中 badge（色值）与 source_app
        let color_hits = store.list("色值 figma", 20);
        assert_eq!(color_hits.len(), 1);
        assert_eq!(color_hits[0].content, "#0066FF");

        // 字面未命中时回退 nucleo 模糊匹配（"zdin" 模糊命中 "zed-industries"）
        let fuzzy = store.list("zdin", 20);
        assert_eq!(fuzzy.len(), 1);
        assert!(fuzzy[0].content.contains("zed-industries"));

        // 同分模糊命中保留置顶优先顺序（两条均为 https 链接，"htps" 非字面子串但模糊同分）
        let tie = store.list("htps", 20);
        assert_eq!(tie.len(), 2);
        assert!(tie[0].pinned);
        assert_eq!(tie[0].content, "https://docs.rs/gpui");
    }

    #[test]
    fn color_smart_suggestion_and_execute_autopastes_converted_value() {
        let (module, handle) = ClipboardModule::new(true, Vec::new());
        {
            let mut st = handle.state.write().unwrap();
            st.store = Some(Arc::new(ClipboardStore::open_in_memory().unwrap()));
        }

        handle.ingest_external_text("#0066FF", "Figma");
        let hits = module.query(&QueryContext {
            raw_input: String::new(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, "clip.suggest.color");
        assert_eq!(hits[0].primary_action.id, "suggest.color");
        assert_eq!(hits[0].inline_answer.as_deref(), Some("rgb(0, 102, 255)"));

        let ctx = ModuleContext {
            module_id: "builtin.clipboard".into(),
            data_dir: std::env::temp_dir(),
            permissions: nookim_sdk::PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: nookim_sdk::TargetPrivilege::Unknown,
            },
        };
        let outcome = module
            .execute("suggest.color", Payload::Empty, &ctx)
            .unwrap();
        assert!(
            matches!(outcome, ActionOutcome::AutoPaste(ref s) if s == "rgb(0, 102, 255)"),
            "unexpected outcome: {outcome:?}"
        );

        // 回贴转换结果自身不应被再次当作外部复制入库
        handle.ingest_external_text("rgb(0, 102, 255)", "Figma");
        assert_eq!(handle.count(), 1);
    }

    fn make_temp_test_dir(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(1);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nookim-mod-clipboard-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn record_image_dedups_persists_filters_and_cleans_orphan_pngs() {
        let root = make_temp_test_dir("img-store");
        let images_dir = root.join("images");
        let store = ClipboardStore::open_file(&root.join("history.db")).unwrap();

        assert!(
            store
                .record_image(&[], 100, 100, "Preview", &images_dir)
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .record_image(b"png-bytes", 0, 100, "Preview", &images_dir)
                .unwrap()
                .is_none()
        );

        let png_a = b"\x89PNG\r\n\x1a\nfake-image-a";
        let png_b = b"\x89PNG\r\n\x1a\nfake-image-b";

        let r1 = store
            .record_image(png_a, 1920, 1080, "Preview", &images_dir)
            .unwrap()
            .unwrap();
        assert_eq!(r1.kind, ClipboardKind::Image);
        assert_eq!(r1.kind.as_str(), "image");
        assert_eq!(ClipboardKind::from_str_lossy("image"), ClipboardKind::Image);
        assert_eq!(r1.kind.badge(), "图片");
        assert_eq!(r1.preview_line, "图片 · 1920 × 1080");
        assert_eq!(r1.char_count, 0);
        assert_eq!(r1.image_width, Some(1920));
        assert_eq!(r1.image_height, Some(1080));
        let path_a = r1.image_path.clone().unwrap();
        assert!(path_a.exists());
        assert_eq!(std::fs::read(&path_a).unwrap(), png_a);

        // 相同字节去重，刷新来源应用且保留磁盘文件
        let r1_dup = store
            .record_image(png_a, 1920, 1080, "Figma", &images_dir)
            .unwrap()
            .unwrap();
        assert_eq!(r1_dup.id, r1.id);
        assert_eq!(store.count(), 1);
        assert_eq!(r1_dup.source_app, "Figma");

        // 若磁盘 PNG 意外丢失，去重刷新时自动补写
        std::fs::remove_file(&path_a).unwrap();
        assert!(!path_a.exists());
        let _ = store
            .record_image(png_a, 1920, 1080, "Figma", &images_dir)
            .unwrap()
            .unwrap();
        assert!(path_a.exists());

        let r2 = store
            .record_image(png_b, 800, 600, "Safari", &images_dir)
            .unwrap()
            .unwrap();
        let path_b = r2.image_path.clone().unwrap();
        assert!(path_b.exists());

        // 筛选：按「图片」、分辨率与来源应用均可命中
        assert_eq!(store.list("图片", 20).len(), 2);
        let res_hits = store.list("1920", 20);
        assert_eq!(res_hits.len(), 1);
        assert_eq!(res_hits[0].id, r1.id);
        let app_hits = store.list("safari", 20);
        assert_eq!(app_hits.len(), 1);
        assert_eq!(app_hits[0].id, r2.id);

        // delete 删除单条记录并同步清理孤立 PNG
        store.delete(r2.id);
        assert!(!path_b.exists());
        assert!(path_a.exists());

        // clear_unpinned 保留置顶图片 PNG，清理未置顶图片 PNG
        let r3 = store
            .record_image(png_b, 640, 480, "WeChat", &images_dir)
            .unwrap()
            .unwrap();
        let path_c = r3.image_path.clone().unwrap();
        assert!(path_c.exists());
        store.toggle_pin(r1.id);
        store.clear_unpinned();
        assert!(path_a.exists());
        assert!(!path_c.exists());
        assert_eq!(store.count(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn legacy_database_migrates_image_columns_without_losing_text_records() {
        let root = make_temp_test_dir("legacy-migrate");
        let db_path = root.join("history.db");
        let images_dir = root.join("images");

        {
            let conn = rusqlite::Connection::open(&db_path).unwrap();
            conn.execute_batch(
                "
                CREATE TABLE clipboard_items (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    content TEXT NOT NULL,
                    preview_line TEXT NOT NULL,
                    source_app TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    pinned INTEGER NOT NULL DEFAULT 0,
                    created_at INTEGER NOT NULL,
                    char_count INTEGER NOT NULL
                );
                INSERT INTO clipboard_items (content, preview_line, source_app, kind, pinned, created_at, char_count)
                VALUES ('legacy text', 'legacy text', 'Notes', 'text', 1, 1700000000, 11);
                ",
            )
            .unwrap();
        }

        let store = ClipboardStore::open_file(&db_path).unwrap();
        let existing = store.list("", 20);
        assert_eq!(existing.len(), 1);
        assert_eq!(existing[0].content, "legacy text");
        assert!(existing[0].pinned);
        assert!(existing[0].image_path.is_none());
        assert!(existing[0].image_width.is_none());
        assert!(existing[0].image_height.is_none());

        let img = store
            .record_image(b"\x89PNG\r\n\x1a\nmigrated", 1280, 720, "Preview", &images_dir)
            .unwrap()
            .unwrap();
        assert_eq!(img.kind, ClipboardKind::Image);
        assert_eq!(store.count(), 2);
        assert!(img.image_path.unwrap().exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ingest_external_image_respects_excluded_apps_self_copy_and_nookim_source() {
        let root = make_temp_test_dir("ingest-img");
        let images_dir = root.join("images");
        let (_module, handle) = ClipboardModule::new(true, vec!["1Password".into()]);
        {
            let mut st = handle.state.write().unwrap();
            st.store = Some(Arc::new(
                ClipboardStore::open_file(&root.join("history.db")).unwrap(),
            ));
            st.images_dir = Some(images_dir.clone());
        }

        let png_1 = b"\x89PNG\r\n\x1a\nshot-one";
        let png_2 = b"\x89PNG\r\n\x1a\nshot-two";

        // 排除列表中的应用不入库
        handle.ingest_external_image(png_1, 320, 240, "1Password");
        assert_eq!(handle.count(), 0);

        // 桌角自身 F1 截屏（来源为空或含 nookim）正常收录并标准化为「桌角截屏」
        handle.ingest_external_image(png_1, 320, 240, "Nookim");
        assert_eq!(handle.count(), 1);
        let recs = handle.records("");
        assert_eq!(recs[0].source_app, "桌角截屏");
        assert!(handle.fresh_suggestion_hit().is_none());

        // 历史回贴自身写回的同一 PNG 被跳过，且不增加 version
        let ver_before = handle.version();
        let saved_path = recs[0].image_path.clone().unwrap();
        handle.mark_self_copied_image(&saved_path);
        handle.ingest_external_image(png_1, 320, 240, "Nookim");
        assert_eq!(handle.version(), ver_before);

        // 新的截屏图正常入库，空来源同样标准化为「桌角截屏」
        handle.ingest_external_image(png_2, 640, 480, "");
        assert_eq!(handle.count(), 2);
        let recs_after = handle.records("640");
        assert_eq!(recs_after.len(), 1);
        assert_eq!(recs_after[0].source_app, "桌角截屏");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn fresh_record_respects_smart_suggest_flag_and_window() {
        let (_module, handle) = ClipboardModule::new(true, Vec::new());
        {
            let mut st = handle.state.write().unwrap();
            st.store = Some(Arc::new(ClipboardStore::open_in_memory().unwrap()));
        }

        assert!(handle.fresh_record().is_none());

        handle.ingest_external_text(r#"{"ok":1}"#, "Code.exe");
        let rec = handle.fresh_record().expect("expected fresh record");
        assert_eq!(rec.content, r#"{"ok":1}"#);
        assert_eq!(rec.kind, ClipboardKind::Json);

        handle.set_smart_suggest_enabled(false);
        assert!(handle.fresh_record().is_none());

        handle.set_smart_suggest_enabled(true);
        assert_eq!(
            handle.fresh_record().map(|r| r.content),
            Some(r#"{"ok":1}"#.to_string())
        );

        if let Some(expired) = Instant::now().checked_sub(SMART_SUGGEST_WINDOW) {
            handle.state.write().unwrap().fresh.as_mut().unwrap().captured_at = expired;
            assert!(handle.fresh_record().is_none());
        }
    }
}
