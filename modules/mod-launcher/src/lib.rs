pub mod bookmarks;
pub mod scanner;
pub mod system_settings;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use nookim_sdk::{
    Action, ActionOutcome, Capability, McpExposurePolicy, ModuleContext, ModuleError,
    ModuleManifest, ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal,
    SupportedOs,
};
use notify::{RecursiveMode, Watcher};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

use crate::bookmarks::{
    BookmarkCache, BookmarkEntry, InstalledBrowser, discover_installed_browsers,
    discover_local_project_dirs, parse_direct_url_input,
};
use crate::scanner::{
    IndexedApp, build_pinyin_keys, icon_cache_path, scan_installed_apps, watched_app_directories,
};
use crate::system_settings::{SystemSettingEntry, builtin_system_settings};

const ICON_CACHE_SIZE_PX: u32 = 48;

#[derive(Debug, Clone)]
pub struct WorkspaceItem {
    pub id: String,
    pub label: String,
    pub alias: Option<String>,
    pub local_path: String,
    pub full_pinyin: String,
    pub abbr_pinyin: String,
}

impl WorkspaceItem {
    pub fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        alias: Option<String>,
        local_path: impl Into<String>,
    ) -> Self {
        let label = label.into();
        let (full_pinyin, abbr_pinyin) = build_pinyin_keys(&label);
        Self {
            id: id.into(),
            label,
            alias,
            local_path: local_path.into(),
            full_pinyin,
            abbr_pinyin,
        }
    }
}

#[derive(Debug, Clone)]
pub struct QuicklinkItem {
    pub id: String,
    pub title: String,
    pub url_template: String,
    pub keyword: Option<String>,
    pub full_pinyin: String,
    pub abbr_pinyin: String,
}

impl QuicklinkItem {
    pub fn new(
        id: impl Into<String>,
        title: impl Into<String>,
        url_template: impl Into<String>,
        keyword: Option<String>,
    ) -> Self {
        let title = title.into();
        let (full_pinyin, abbr_pinyin) = build_pinyin_keys(&title);
        Self {
            id: id.into(),
            title,
            url_template: url_template.into(),
            keyword,
            full_pinyin,
            abbr_pinyin,
        }
    }
}

#[derive(Default)]
struct LauncherCatalog {
    apps: Vec<IndexedApp>,
    workspaces: Vec<WorkspaceItem>,
    discovered_projects: Vec<WorkspaceItem>,
    quicklinks: Vec<QuicklinkItem>,
    browsers: Vec<InstalledBrowser>,
    system_settings: Vec<SystemSettingEntry>,
    frecency: HashMap<String, u32>,
    frecency_file: Option<PathBuf>,
    icon_cache_dir: Option<PathBuf>,
}

/// 线程安全控制器：允许外壳/设置在运行时热同步目录、网址、重扫应用、订阅后台更新版本号。
#[derive(Clone)]
pub struct LauncherHandle {
    catalog: Arc<RwLock<LauncherCatalog>>,
    bookmarks: Arc<Mutex<BookmarkCache>>,
    version: Arc<AtomicU64>,
    watcher_started: Arc<AtomicBool>,
}

impl LauncherHandle {
    pub fn catalog_version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn set_workspaces(&self, workspaces: Vec<WorkspaceItem>) {
        if let Ok(mut cat) = self.catalog.write() {
            let configured_paths = collect_normalized_paths(&workspaces);
            cat.discovered_projects
                .retain(|p| !configured_paths.contains(&normalize_dir_path(&p.local_path)));
            cat.workspaces = workspaces;
        }
        self.bump_version();
    }

    pub fn set_quicklinks(&self, quicklinks: Vec<QuicklinkItem>) {
        if let Ok(mut cat) = self.catalog.write() {
            cat.quicklinks = quicklinks;
        }
        self.bump_version();
    }

    /// 重新扫描本机应用、项目目录、已安装浏览器并刷新书签缓存，立即命中已有本地 PNG 图标缓存，并异步后台提取缺失图标。
    pub fn rescan_apps(&self) -> usize {
        let mut scanned = scan_installed_apps();
        let discovered_raw = discover_local_project_dirs();
        let browsers = discover_installed_browsers();
        let cache_dir = self
            .catalog
            .read()
            .ok()
            .and_then(|c| c.icon_cache_dir.clone());

        let mut missing_jobs: Vec<(String, String, PathBuf)> = Vec::new();
        if let Some(dir) = &cache_dir {
            for app in &mut scanned {
                let target_png = icon_cache_path(dir, &app.icon_source);
                if target_png.exists() {
                    app.icon_png = Some(target_png);
                } else {
                    missing_jobs.push((app.id.clone(), app.icon_source.clone(), target_png));
                }
            }
        }

        let count = scanned.len();
        if let Ok(mut cat) = self.catalog.write() {
            cat.apps = scanned;
            cat.discovered_projects = build_discovered_projects(&cat.workspaces, discovered_raw);
            cat.browsers = browsers;
        }
        if let Ok(mut bm) = self.bookmarks.lock() {
            bm.refresh_if_needed();
        }
        self.bump_version();

        if !missing_jobs.is_empty() {
            self.spawn_icon_warmup(missing_jobs);
        }
        count
    }

    pub fn app_count(&self) -> usize {
        self.catalog.read().map(|c| c.apps.len()).unwrap_or(0)
    }

    fn bump_version(&self) {
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    fn spawn_icon_warmup(&self, jobs: Vec<(String, String, PathBuf)>) {
        let catalog = self.catalog.clone();
        let version = self.version.clone();
        let _ = thread::Builder::new()
            .name("nookim-icon-warmup".into())
            .spawn(move || {
                let batch: Vec<(String, PathBuf)> = jobs
                    .iter()
                    .map(|(_, src, dst)| (src.clone(), dst.clone()))
                    .collect();
                let extracted =
                    nookim_platform::extract_app_icons_batch(&batch, ICON_CACHE_SIZE_PX);
                if extracted == 0 {
                    return;
                }
                if let Ok(mut cat) = catalog.write() {
                    let mut map: HashMap<String, PathBuf> = HashMap::new();
                    for (app_id, _, dst) in jobs {
                        if dst.exists() {
                            map.insert(app_id, dst);
                        }
                    }
                    for app in &mut cat.apps {
                        if let Some(png) = map.get(&app.id) {
                            app.icon_png = Some(png.clone());
                        }
                    }
                }
                version.fetch_add(1, Ordering::Relaxed);
            });
    }

    fn ensure_watcher_started(&self) {
        if self.watcher_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let dirs = watched_app_directories();
        if dirs.is_empty() {
            return;
        }
        let handle = self.clone();
        let _ = thread::Builder::new()
            .name("nookim-app-watcher".into())
            .spawn(move || {
                let (tx, rx) = mpsc::channel();
                let Ok(mut watcher) =
                    notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
                        if res.is_ok() {
                            let _ = tx.send(());
                        }
                    })
                else {
                    return;
                };

                for dir in dirs {
                    let _ = watcher.watch(&dir, RecursiveMode::Recursive);
                }

                // 600ms 防抖：安装器连续写入多个文件时仅合并为一次增量重扫与新图标提取
                let debounce = Duration::from_millis(600);
                let mut pending_since: Option<Instant> = None;
                loop {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(()) => {
                            pending_since = Some(Instant::now());
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            if let Some(since) = pending_since
                                && since.elapsed() >= debounce
                            {
                                pending_since = None;
                                handle.rescan_apps();
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            });
    }
}

/// 核心统一启动器模块（M1：替代 Flow Launcher）
/// - 扫描并实时监听本机应用（开始菜单 + UWP 商店应用 + 原版彩色图标缓存 + 拼音/模糊/频率加权）；
/// - 常用目录工作区直达（支持默认打开、VS Code 打开、终端打开、复制路径）；
/// - Quicklinks 快捷网址与 `{query}` 参数搜索（如 `gh gpui`）。
pub struct LauncherModule {
    manifest: ModuleManifest,
    catalog: Arc<RwLock<LauncherCatalog>>,
    bookmarks: Arc<Mutex<BookmarkCache>>,
    handle: LauncherHandle,
}

impl LauncherModule {
    pub fn new(
        workspaces: Vec<WorkspaceItem>,
        quicklinks: Vec<QuicklinkItem>,
    ) -> (Self, LauncherHandle) {
        let catalog = Arc::new(RwLock::new(LauncherCatalog {
            apps: Vec::new(),
            workspaces,
            discovered_projects: Vec::new(),
            quicklinks,
            browsers: Vec::new(),
            system_settings: builtin_system_settings(),
            frecency: HashMap::new(),
            frecency_file: None,
            icon_cache_dir: None,
        }));
        let bookmarks = Arc::new(Mutex::new(BookmarkCache::default()));
        let handle = LauncherHandle {
            catalog: catalog.clone(),
            bookmarks: bookmarks.clone(),
            version: Arc::new(AtomicU64::new(0)),
            watcher_started: Arc::new(AtomicBool::new(false)),
        };
        let module = Self {
            manifest: ModuleManifest {
                id: "core.launcher",
                name: "应用与快捷入口",
                icon: "launcher",
                triggers: &[],
                capabilities: &[Capability::LaunchApp, Capability::OpenUrl],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: true,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            catalog,
            bookmarks,
            handle: handle.clone(),
        };
        (module, handle)
    }

    #[cfg(test)]
    fn with_custom_apps(
        apps: Vec<IndexedApp>,
        workspaces: Vec<WorkspaceItem>,
        quicklinks: Vec<QuicklinkItem>,
    ) -> Self {
        Self::with_custom_data(
            apps,
            workspaces,
            Vec::new(),
            quicklinks,
            Vec::new(),
            Vec::new(),
        )
    }

    #[cfg(test)]
    fn with_custom_data(
        apps: Vec<IndexedApp>,
        workspaces: Vec<WorkspaceItem>,
        discovered_projects: Vec<WorkspaceItem>,
        quicklinks: Vec<QuicklinkItem>,
        browsers: Vec<InstalledBrowser>,
        bookmark_entries: Vec<BookmarkEntry>,
    ) -> Self {
        let catalog = Arc::new(RwLock::new(LauncherCatalog {
            apps,
            workspaces,
            discovered_projects,
            quicklinks,
            browsers,
            system_settings: builtin_system_settings(),
            frecency: HashMap::new(),
            frecency_file: None,
            icon_cache_dir: None,
        }));
        let bookmarks = Arc::new(Mutex::new(BookmarkCache::with_entries(bookmark_entries)));
        let handle = LauncherHandle {
            catalog: catalog.clone(),
            bookmarks: bookmarks.clone(),
            version: Arc::new(AtomicU64::new(0)),
            watcher_started: Arc::new(AtomicBool::new(true)),
        };
        Self {
            manifest: ModuleManifest {
                id: "core.launcher",
                name: "应用与快捷入口",
                icon: "launcher",
                triggers: &[],
                capabilities: &[Capability::LaunchApp, Capability::OpenUrl],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: true,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            catalog,
            bookmarks,
            handle,
        }
    }

    fn bump_frecency(&self, item_key: &str) {
        if let Ok(mut cat) = self.catalog.write() {
            *cat.frecency.entry(item_key.to_string()).or_insert(0) += 1;
            if let Some(path) = &cat.frecency_file {
                if let Some(parent) = path.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                if let Ok(json) = serde_json::to_string_pretty(&cat.frecency) {
                    let _ = fs::write(path, json);
                }
            }
        }
    }

    fn find_workspace_path(&self, ws_id: &str) -> ModuleResult<String> {
        self.catalog
            .read()
            .ok()
            .and_then(|c| {
                c.workspaces
                    .iter()
                    .chain(c.discovered_projects.iter())
                    .find(|w| w.id == ws_id)
                    .map(|w| w.local_path.clone())
            })
            .ok_or_else(|| ModuleError::Execution(format!("未找到工作区目录: {ws_id}")))
    }

    fn find_browser_path(&self, browser_id: &str) -> ModuleResult<String> {
        self.catalog
            .read()
            .ok()
            .and_then(|c| {
                c.browsers
                    .iter()
                    .find(|b| b.id == browser_id)
                    .map(|b| b.app_path.clone())
            })
            .ok_or_else(|| ModuleError::Execution(format!("未找到浏览器: {browser_id}")))
    }
}

impl NookimModule for LauncherModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn on_enable(&self, ctx: &ModuleContext) -> ModuleResult<()> {
        let frecency_path = ctx.data_dir.join("frecency.json");
        let icon_cache_dir = ctx
            .data_dir
            .parent()
            .and_then(|p| p.parent())
            .unwrap_or(&ctx.data_dir)
            .join("cache")
            .join("icons");
        let _ = fs::create_dir_all(&icon_cache_dir);

        let loaded_frecency: HashMap<String, u32> = fs::read_to_string(&frecency_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        if let Ok(mut cat) = self.catalog.write() {
            cat.frecency = loaded_frecency;
            cat.frecency_file = Some(frecency_path);
            cat.icon_cache_dir = Some(icon_cache_dir);
        }

        // 首次扫描并异步预热彩色图标，同时启动 OS 级实时目录监听（新装软件秒级同步）
        self.handle.rescan_apps();
        self.handle.ensure_watcher_started();
        Ok(())
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim();
        if q.starts_with('>') {
            return Vec::new();
        }

        if let Some(bm_query) = parse_bookmark_prefix(q) {
            let (bm_frecency, browsers) = {
                let Ok(cat) = self.catalog.read() else {
                    return Vec::new();
                };
                (extract_bookmark_frecency(&cat.frecency), cat.browsers.clone())
            };
            let Ok(mut bm_cache) = self.bookmarks.lock() else {
                return Vec::new();
            };
            bm_cache.refresh_if_needed();
            return query_bookmarks(
                self.manifest.id,
                bm_cache.entries(),
                bm_query,
                &bm_frecency,
                &browsers,
                14,
                true,
            );
        }

        let mut hits: Vec<QueryHit> = Vec::new();
        let (should_merge_bookmarks, bm_frecency, browsers) = {
            let Ok(cat) = self.catalog.read() else {
                return Vec::new();
            };

            if q.is_empty() {
                for ws in &cat.workspaces {
                    if ws.local_path.trim().is_empty() {
                        continue;
                    }
                    let freq = cat.frecency.get(&ws.id).copied().unwrap_or(0);
                    hits.push(build_workspace_hit(
                        self.manifest.id,
                        ws,
                        260 + freq.min(40) * 12,
                    ));
                }
                for ql in &cat.quicklinks {
                    let freq = cat.frecency.get(&ql.id).copied().unwrap_or(0);
                    hits.push(build_quicklink_hit(
                        self.manifest.id,
                        ql,
                        None,
                        220 + freq.min(40) * 12,
                    ));
                }

                let mut ranked_apps: Vec<(&IndexedApp, u32)> = cat
                    .apps
                    .iter()
                    .map(|app| {
                        let freq = cat.frecency.get(&app.id).copied().unwrap_or(0);
                        (app, freq)
                    })
                    .collect();
                ranked_apps.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.name.cmp(&b.0.name)));

                for (app, freq) in ranked_apps.into_iter().take(6) {
                    hits.push(build_app_hit(
                        self.manifest.id,
                        app,
                        180 + freq.min(40) * 15,
                    ));
                }
                hits.sort_by_key(|h| std::cmp::Reverse(h.score));
                hits.truncate(8);
                return hits;
            }

            if let Some(proj_query) = parse_project_prefix(q) {
                return query_projects(self.manifest.id, &cat, proj_query);
            }

            if let Some(sys_query) = parse_system_settings_prefix(q) {
                return query_system_settings(self.manifest.id, &cat, sys_query, 14, true);
            }

            if let Some((normalized_url, display_host)) = parse_direct_url_input(q) {
                hits.extend(build_direct_url_hits(
                    self.manifest.id,
                    &normalized_url,
                    &display_host,
                    &cat.browsers,
                    &cat.apps,
                ));
            }

            let mut matcher = Matcher::new(Config::DEFAULT);
            let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
            let mut buf = Vec::new();
            let q_lower = q.to_ascii_lowercase();

            for ql in &cat.quicklinks {
                if let Some(kw) = &ql.keyword {
                    let kw_lower = kw.to_ascii_lowercase();
                    if let Some(rest) = q.strip_prefix(kw.as_str()).or_else(|| {
                        if q_lower.starts_with(&kw_lower) {
                            Some(&q[kw.len()..])
                        } else {
                            None
                        }
                    }) {
                        if rest.starts_with(' ')
                            && !rest.trim().is_empty()
                            && ql.url_template.contains("{query}")
                        {
                            hits.push(build_quicklink_hit(
                                self.manifest.id,
                                ql,
                                Some(rest.trim()),
                                960,
                            ));
                            continue;
                        }
                        if rest.is_empty() {
                            hits.push(build_quicklink_hit(self.manifest.id, ql, None, 860));
                            continue;
                        }
                    }
                }

                if let Some(score) = match_preindexed(
                    &pattern,
                    &mut matcher,
                    &mut buf,
                    &ql.title,
                    &ql.full_pinyin,
                    &ql.abbr_pinyin,
                    ql.keyword.as_deref(),
                ) {
                    let freq = cat.frecency.get(&ql.id).copied().unwrap_or(0);
                    hits.push(build_quicklink_hit(
                        self.manifest.id,
                        ql,
                        None,
                        score.saturating_add(160).saturating_add(freq.min(30) * 10),
                    ));
                }
            }

            for ws in cat.workspaces.iter().chain(cat.discovered_projects.iter()) {
                if ws.local_path.trim().is_empty() {
                    continue;
                }
                let exact_alias = ws
                    .alias
                    .as_deref()
                    .is_some_and(|a| a.eq_ignore_ascii_case(q));
                let score = if exact_alias {
                    Some(900)
                } else {
                    match_preindexed(
                        &pattern,
                        &mut matcher,
                        &mut buf,
                        &ws.label,
                        &ws.full_pinyin,
                        &ws.abbr_pinyin,
                        ws.alias.as_deref(),
                    )
                };
                if let Some(s) = score {
                    let freq = cat.frecency.get(&ws.id).copied().unwrap_or(0);
                    hits.push(build_workspace_hit(
                        self.manifest.id,
                        ws,
                        s.saturating_add(220).saturating_add(freq.min(40) * 14),
                    ));
                }
            }

            let mut app_hits: Vec<QueryHit> = Vec::new();
            for app in &cat.apps {
                if let Some(s) = match_preindexed(
                    &pattern,
                    &mut matcher,
                    &mut buf,
                    &app.name,
                    &app.full_pinyin,
                    &app.abbr_pinyin,
                    app.alias.as_deref(),
                ) {
                    let freq = cat.frecency.get(&app.id).copied().unwrap_or(0);
                    let alias_prefix = app
                        .alias
                        .as_ref()
                        .is_some_and(|a| a.to_ascii_lowercase().starts_with(&q_lower));
                    let prefix_bonus = if app.name.to_ascii_lowercase().starts_with(&q_lower)
                        || app.abbr_pinyin.starts_with(&q_lower)
                        || alias_prefix
                    {
                        90
                    } else {
                        0
                    };
                    app_hits.push(build_app_hit(
                        self.manifest.id,
                        app,
                        s.saturating_add(180)
                            .saturating_add(prefix_bonus)
                            .saturating_add(freq.min(40) * 18),
                    ));
                }
            }

            app_hits.sort_by_key(|h| std::cmp::Reverse(h.score));
            app_hits.truncate(12);
            hits.extend(app_hits);

            if q.chars().count() >= 2 {
                hits.extend(query_system_settings(self.manifest.id, &cat, q, 6, false));
                (
                    true,
                    extract_bookmark_frecency(&cat.frecency),
                    cat.browsers.clone(),
                )
            } else {
                (false, HashMap::new(), Vec::new())
            }
        };

        if should_merge_bookmarks
            && let Ok(mut bm_cache) = self.bookmarks.lock()
        {
            bm_cache.refresh_if_needed();
            hits.extend(query_bookmarks(
                self.manifest.id,
                bm_cache.entries(),
                q,
                &bm_frecency,
                &browsers,
                3,
                false,
            ));
        }

        hits.sort_by_key(|h| std::cmp::Reverse(h.score));
        hits.truncate(14);
        hits
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if let Some(target_key) = action_id.strip_prefix("launch_app::") {
            let launch_target = self
                .catalog
                .read()
                .ok()
                .and_then(|c| {
                    c.apps
                        .iter()
                        .find(|a| a.id == target_key)
                        .map(|a| a.launch_target.clone())
                })
                .ok_or_else(|| ModuleError::Execution(format!("未找到应用: {target_key}")))?;
            self.bump_frecency(target_key);
            return Ok(ActionOutcome::OpenExternalUrl(launch_target));
        }

        if let Some(ws_id) = action_id.strip_prefix("open_ws::") {
            let local_path = self.find_workspace_path(ws_id)?;
            self.bump_frecency(ws_id);
            return Ok(ActionOutcome::OpenExternalUrl(local_path));
        }

        if let Some(ws_id) = action_id.strip_prefix("ws_antigravity::") {
            let local_path = self.find_workspace_path(ws_id)?;
            self.bump_frecency(ws_id);
            return Ok(spawn_antigravity_outcome(local_path));
        }

        if let Some(ws_id) = action_id.strip_prefix("ws_vscode::") {
            let local_path = self.find_workspace_path(ws_id)?;
            self.bump_frecency(ws_id);
            return Ok(spawn_vscode_outcome(local_path));
        }

        if let Some(ws_id) = action_id.strip_prefix("ws_terminal::") {
            let local_path = self.find_workspace_path(ws_id)?;
            self.bump_frecency(ws_id);
            return if cfg!(target_os = "windows") {
                Ok(ActionOutcome::SpawnDetached {
                    program: "wt.exe".into(),
                    args: vec!["-d".into(), local_path],
                })
            } else {
                Ok(ActionOutcome::SpawnDetached {
                    program: "open".into(),
                    args: vec!["-a".into(), "Terminal".into(), local_path],
                })
            };
        }

        if let Some(ws_id) = action_id.strip_prefix("ws_copy_path::") {
            let local_path = self.find_workspace_path(ws_id)?;
            return Ok(ActionOutcome::CopyToClipboard(local_path));
        }

        if let Some(url) = action_id.strip_prefix("open_url::") {
            return Ok(ActionOutcome::OpenExternalUrl(url.to_string()));
        }

        if let Some(url) = action_id.strip_prefix("copy_url::") {
            return Ok(ActionOutcome::CopyToClipboard(url.to_string()));
        }

        if let Some(rest) = action_id.strip_prefix("open_url_in::") {
            let (browser_id, url) = rest
                .split_once("::")
                .ok_or_else(|| ModuleError::InvalidPayload("invalid browser url action".into()))?;
            let app_path = self.find_browser_path(browser_id)?;
            return if cfg!(target_os = "macos") {
                Ok(ActionOutcome::SpawnDetached {
                    program: "open".into(),
                    args: vec!["-a".into(), app_path, url.to_string()],
                })
            } else {
                Ok(ActionOutcome::SpawnDetached {
                    program: app_path,
                    args: vec![url.to_string()],
                })
            };
        }

        if let Some(rest) = action_id.strip_prefix("open_bm::") {
            let (bm_id, url) = rest
                .split_once("::")
                .ok_or_else(|| ModuleError::InvalidPayload("invalid bookmark action".into()))?;
            self.bump_frecency(bm_id);
            return Ok(ActionOutcome::OpenExternalUrl(url.to_string()));
        }

        if let Some(sys_id) = action_id.strip_prefix("open_sys::") {
            let uri = self
                .catalog
                .read()
                .ok()
                .and_then(|c| {
                    c.system_settings
                        .iter()
                        .find(|e| e.id == sys_id)
                        .map(|e| e.uri.clone())
                })
                .ok_or_else(|| ModuleError::Execution(format!("未找到系统设置项: {sys_id}")))?;
            self.bump_frecency(sys_id);
            return Ok(ActionOutcome::OpenExternalUrl(uri));
        }

        if let Some(rest) = action_id.strip_prefix("open_ql::") {
            let (ql_id, url) = rest
                .split_once("::")
                .ok_or_else(|| ModuleError::InvalidPayload("invalid quicklink action".into()))?;
            self.bump_frecency(ql_id);
            return Ok(ActionOutcome::OpenExternalUrl(url.to_string()));
        }

        Ok(ActionOutcome::Done)
    }
}

fn match_preindexed(
    pattern: &Pattern,
    matcher: &mut Matcher,
    buf: &mut Vec<char>,
    title: &str,
    full_pinyin: &str,
    abbr_pinyin: &str,
    alias: Option<&str>,
) -> Option<u32> {
    buf.clear();
    let mut best = pattern.score(Utf32Str::new(title, buf), matcher);

    if !full_pinyin.is_empty() {
        buf.clear();
        if let Some(s) = pattern.score(Utf32Str::new(full_pinyin, buf), matcher) {
            best = Some(best.map_or(s, |cur| cur.max(s)));
        }
    }
    if !abbr_pinyin.is_empty() {
        buf.clear();
        if let Some(s) = pattern.score(Utf32Str::new(abbr_pinyin, buf), matcher) {
            let boosted = s.saturating_add(16);
            best = Some(best.map_or(boosted, |cur| cur.max(boosted)));
        }
    }
    if let Some(al) = alias {
        buf.clear();
        if let Some(s) = pattern.score(Utf32Str::new(al, buf), matcher) {
            let boosted = s.saturating_add(24);
            best = Some(best.map_or(boosted, |cur| cur.max(boosted)));
        }
    }
    best
}

fn build_app_hit(module_id: &str, app: &IndexedApp, score: u32) -> QueryHit {
    QueryHit {
        module_id: module_id.into(),
        id: app.id.clone(),
        icon: "app".into(),
        icon_image: app.icon_png.clone(),
        title: app.name.clone(),
        meta: Some(app.source_label.clone()),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("launch_app::{}", app.id),
            label: "打开".into(),
            icon: "open".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: Vec::new(),
    }
}

fn build_workspace_hit(module_id: &str, ws: &WorkspaceItem, score: u32) -> QueryHit {
    QueryHit {
        module_id: module_id.into(),
        id: ws.id.clone(),
        icon: "folder".into(),
        icon_image: None,
        title: ws.label.clone(),
        meta: Some(shorten_home_path(&ws.local_path)),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("open_ws::{}", ws.id),
            label: "打开目录".into(),
            icon: "folder".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![
            Action {
                id: format!("ws_antigravity::{}", ws.id),
                label: "在 Antigravity 中打开".into(),
                icon: "open".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("ws_vscode::{}", ws.id),
                label: "在 VS Code 中打开".into(),
                icon: "open".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("ws_terminal::{}", ws.id),
                label: "在终端中打开".into(),
                icon: "sh".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("ws_copy_path::{}", ws.id),
                label: "复制目录路径".into(),
                icon: "copy".into(),
                shortcut: None,
                requires_confirmation: false,
            },
        ],
    }
}

fn build_direct_url_hits(
    module_id: &str,
    normalized_url: &str,
    display_host: &str,
    browsers: &[InstalledBrowser],
    apps: &[IndexedApp],
) -> Vec<QueryHit> {
    let mut hits = Vec::with_capacity(1 + browsers.len());

    let mut default_secondary: Vec<Action> = browsers
        .iter()
        .map(|browser| Action {
            id: format!("open_url_in::{}::{normalized_url}", browser.id),
            label: format!("用 {} 打开", browser.name),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        })
        .collect();
    default_secondary.push(Action {
        id: format!("copy_url::{normalized_url}"),
        label: "复制网址".into(),
        icon: "copy".into(),
        shortcut: None,
        requires_confirmation: false,
    });

    hits.push(QueryHit {
        module_id: module_id.into(),
        id: format!("url:default:{display_host}"),
        icon: "web".into(),
        icon_image: None,
        title: format!("打开网址 · {display_host}"),
        meta: Some(normalized_url.to_string()),
        inline_answer: None,
        score: 1160,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("open_url::{normalized_url}"),
            label: "默认浏览器打开".into(),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: default_secondary,
    });

    for (idx, browser) in browsers.iter().enumerate() {
        let icon_image = apps
            .iter()
            .find(|app| app.launch_target.eq_ignore_ascii_case(&browser.app_path))
            .and_then(|app| app.icon_png.clone());

        hits.push(QueryHit {
            module_id: module_id.into(),
            id: format!("url:browser:{}:{display_host}", browser.id),
            icon: "web".into(),
            icon_image,
            title: format!("用 {} 打开", browser.name),
            meta: Some(display_host.to_string()),
            inline_answer: None,
            score: 1150u32.saturating_sub((idx as u32) * 4),
            signal: RowSignal::None,
            primary_action: Action {
                id: format!("open_url_in::{}::{normalized_url}", browser.id),
                label: format!("用 {} 打开", browser.name),
                icon: "web".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: vec![Action {
                id: format!("copy_url::{normalized_url}"),
                label: "复制网址".into(),
                icon: "copy".into(),
                shortcut: None,
                requires_confirmation: false,
            }],
        });
    }

    hits
}

fn build_bookmark_hit(
    module_id: &str,
    bm: &BookmarkEntry,
    browsers: &[InstalledBrowser],
    score: u32,
) -> QueryHit {
    let meta = if bm.folder.trim().is_empty() {
        format!("书签 · {} · {}", bm.browser_label, strip_url_scheme(&bm.url))
    } else {
        format!(
            "书签 · {} · {} · {}",
            bm.browser_label,
            bm.folder.trim(),
            bm.host
        )
    };

    let mut secondary_actions: Vec<Action> = browsers
        .iter()
        .map(|browser| Action {
            id: format!("open_url_in::{}::{}", browser.id, bm.url),
            label: format!("用 {} 打开", browser.name),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        })
        .collect();
    secondary_actions.push(Action {
        id: format!("copy_url::{}", bm.url),
        label: "复制书签链接".into(),
        icon: "copy".into(),
        shortcut: None,
        requires_confirmation: false,
    });

    QueryHit {
        module_id: module_id.into(),
        id: bm.id.clone(),
        icon: "bookmark".into(),
        icon_image: None,
        title: bm.title.clone(),
        meta: Some(meta),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("open_bm::{}::{}", bm.id, bm.url),
            label: "打开书签".into(),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions,
    }
}

fn query_projects(module_id: &str, cat: &LauncherCatalog, proj_query: &str) -> Vec<QueryHit> {
    let mut hits = Vec::new();
    let mut matcher = Matcher::new(Config::DEFAULT);
    let mut buf = Vec::new();
    let pattern = (!proj_query.is_empty())
        .then(|| Pattern::parse(proj_query, CaseMatching::Ignore, Normalization::Smart));

    for (is_configured, ws) in cat
        .workspaces
        .iter()
        .map(|w| (true, w))
        .chain(cat.discovered_projects.iter().map(|w| (false, w)))
    {
        if ws.local_path.trim().is_empty() {
            continue;
        }
        let freq = cat.frecency.get(&ws.id).copied().unwrap_or(0);
        if let Some(pat) = &pattern {
            let exact_alias = ws
                .alias
                .as_deref()
                .is_some_and(|a| a.eq_ignore_ascii_case(proj_query));
            let score = if exact_alias {
                Some(900)
            } else {
                match_preindexed(
                    pat,
                    &mut matcher,
                    &mut buf,
                    &ws.label,
                    &ws.full_pinyin,
                    &ws.abbr_pinyin,
                    ws.alias.as_deref(),
                )
            };
            if let Some(s) = score {
                hits.push(build_workspace_hit(
                    module_id,
                    ws,
                    s.saturating_add(220).saturating_add(freq.min(40) * 14),
                ));
            }
        } else {
            let base = if is_configured { 320 } else { 260 };
            hits.push(build_workspace_hit(
                module_id,
                ws,
                base + freq.min(40) * 14,
            ));
        }
    }

    hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    hits.truncate(14);
    hits
}

fn is_pure_numeric_query(q: &str) -> bool {
    !q.is_empty() && q.bytes().all(|b| b.is_ascii_digit())
}

fn query_bookmarks(
    module_id: &str,
    entries: &[BookmarkEntry],
    q: &str,
    frecency: &HashMap<String, u32>,
    browsers: &[InstalledBrowser],
    limit: usize,
    explicit_prefix: bool,
) -> Vec<QueryHit> {
    if q.is_empty() {
        let mut ranked: Vec<(&BookmarkEntry, u32)> = entries
            .iter()
            .map(|bm| {
                let freq = frecency.get(&bm.id).copied().unwrap_or(0);
                (bm, freq)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        return ranked
            .into_iter()
            .take(limit)
            .map(|(bm, freq)| {
                build_bookmark_hit(module_id, bm, browsers, 200 + freq.min(30) * 12)
            })
            .collect();
    }

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let q_lower = q.to_ascii_lowercase();
    let skip_url_match = !explicit_prefix && is_pure_numeric_query(q);

    let mut bm_hits = Vec::new();
    for bm in entries {
        let url_clean = strip_url_scheme(&bm.url);
        let url_lower = url_clean.to_ascii_lowercase();
        let host_alias = if skip_url_match {
            None
        } else {
            Some(bm.host.as_str())
        };
        let mut best_score = match_preindexed(
            &pattern,
            &mut matcher,
            &mut buf,
            &bm.title,
            &bm.full_pinyin,
            &bm.abbr_pinyin,
            host_alias,
        );

        if !skip_url_match {
            buf.clear();
            if let Some(url_fuzzy) = pattern.score(Utf32Str::new(url_clean, &mut buf), &mut matcher)
            {
                best_score = Some(best_score.map_or(url_fuzzy, |cur| cur.max(url_fuzzy)));
            }
            if url_lower.contains(&q_lower) {
                let substr_bonus = 60u32.saturating_add((q_lower.len() as u32).min(24) * 4);
                best_score = Some(best_score.map_or(substr_bonus, |cur| cur.max(substr_bonus)));
            }
        }

        if let Some(s) = best_score {
            let freq = frecency.get(&bm.id).copied().unwrap_or(0);
            let prefix_bonus = if bm.title.to_ascii_lowercase().starts_with(&q_lower)
                || bm.abbr_pinyin.starts_with(&q_lower)
                || (!skip_url_match
                    && (bm.host.starts_with(&q_lower) || url_lower.starts_with(&q_lower)))
            {
                50
            } else {
                0
            };
            let score = s
                .saturating_add(140)
                .saturating_add(prefix_bonus)
                .saturating_add(freq.min(30) * 12);
            bm_hits.push(build_bookmark_hit(module_id, bm, browsers, score));
        }
    }

    bm_hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    bm_hits.truncate(limit);
    bm_hits
}

fn strip_url_scheme(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .trim_end_matches('/')
}

fn extract_bookmark_frecency(frecency: &HashMap<String, u32>) -> HashMap<String, u32> {
    frecency
        .iter()
        .filter(|(k, _)| k.starts_with("bm:"))
        .map(|(k, &v)| (k.clone(), v))
        .collect()
}

fn parse_project_prefix(q: &str) -> Option<&str> {
    if q.eq_ignore_ascii_case("ws") || q.eq_ignore_ascii_case("proj") || q == "项目" {
        return Some("");
    }
    if let Some(rest) = strip_ascii_prefix_ignore_case(q, "ws ")
        .or_else(|| strip_ascii_prefix_ignore_case(q, "proj "))
        .or_else(|| q.strip_prefix("项目 "))
    {
        return Some(rest.trim());
    }
    None
}

fn parse_system_settings_prefix(q: &str) -> Option<&str> {
    if q.eq_ignore_ascii_case("sys") || q.eq_ignore_ascii_case("set") || q == "系统设置" {
        return Some("");
    }
    if let Some(rest) = strip_ascii_prefix_ignore_case(q, "sys ")
        .or_else(|| strip_ascii_prefix_ignore_case(q, "set "))
        .or_else(|| q.strip_prefix("系统设置 "))
    {
        return Some(rest.trim());
    }
    None
}

fn find_system_settings_icon(apps: &[IndexedApp]) -> Option<PathBuf> {
    apps.iter()
        .find(|app| {
            let target = app.launch_target.to_ascii_lowercase();
            target.ends_with("system settings.app") || target.ends_with("system preferences.app")
        })
        .and_then(|app| app.icon_png.clone())
}

fn query_system_settings(
    module_id: &str,
    cat: &LauncherCatalog,
    q: &str,
    limit: usize,
    explicit_prefix: bool,
) -> Vec<QueryHit> {
    let icon_image = find_system_settings_icon(&cat.apps);
    if q.is_empty() {
        let mut ranked: Vec<(&SystemSettingEntry, u32)> = cat
            .system_settings
            .iter()
            .map(|entry| {
                let freq = cat.frecency.get(&entry.id).copied().unwrap_or(0);
                (entry, freq)
            })
            .collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1));
        return ranked
            .into_iter()
            .take(limit)
            .map(|(entry, freq)| {
                build_system_setting_hit(
                    module_id,
                    entry,
                    icon_image.clone(),
                    240 + freq.min(30) * 14,
                )
            })
            .collect();
    }

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();
    let q_lower = q.to_ascii_lowercase();
    let is_short_ascii = q.is_ascii() && q.len() <= 2;
    let mut sys_hits = Vec::new();

    for entry in &cat.system_settings {
        let title_lower = entry.title.to_ascii_lowercase();
        let kw_lower = entry.keywords.to_ascii_lowercase();
        let title_exact = title_lower == q_lower;
        let title_prefix = title_lower.starts_with(&q_lower);
        let title_contains = title_lower.contains(&q_lower);
        let abbr_prefix = entry.abbr_pinyin.starts_with(&q_lower);
        let kw_token_exact = kw_lower.split_whitespace().any(|t| t == q_lower);
        let kw_token_prefix =
            !is_short_ascii && kw_lower.split_whitespace().any(|t| t.starts_with(&q_lower));
        let kw_contains = !is_short_ascii && kw_lower.contains(&q_lower);
        let kw_abbr_prefix = !is_short_ascii && entry.keywords_abbr_pinyin.starts_with(&q_lower);

        let mut best: Option<u32> = None;

        // 标题与拼音匹配：无前缀短英文缩写（如 "wx" / "nk"）仅允许精确词元或前缀命中，避免跨词模糊噪音
        if !is_short_ascii || explicit_prefix {
            best = match_preindexed(
                &pattern,
                &mut matcher,
                &mut buf,
                &entry.title,
                &entry.full_pinyin,
                &entry.abbr_pinyin,
                None,
            );
            if explicit_prefix
                && let Some(kw_score) = match_preindexed(
                    &pattern,
                    &mut matcher,
                    &mut buf,
                    &entry.keywords,
                    &entry.keywords_full_pinyin,
                    &entry.keywords_abbr_pinyin,
                    None,
                )
            {
                best = Some(best.map_or(kw_score, |cur| cur.max(kw_score)));
            }
        } else if title_prefix || title_contains || abbr_prefix || kw_token_exact {
            best = Some(if title_exact || kw_token_exact {
                320
            } else {
                220
            });
        }

        if title_contains || kw_token_exact || kw_token_prefix || kw_contains || kw_abbr_prefix {
            let substr_base = if title_exact {
                480
            } else if title_prefix {
                340
            } else if title_contains {
                260
            } else if kw_token_exact {
                240
            } else if kw_token_prefix || kw_abbr_prefix {
                210
            } else {
                180
            };
            best = Some(best.map_or(substr_base, |cur| cur.max(substr_base)));
        }

        if let Some(s) = best {
            let freq = cat.frecency.get(&entry.id).copied().unwrap_or(0);
            let boost = if title_exact {
                160
            } else if title_prefix || abbr_prefix {
                95
            } else if title_contains {
                60
            } else {
                20
            };
            let score = s
                .saturating_add(165)
                .saturating_add(boost)
                .saturating_add(freq.min(30) * 14);
            sys_hits.push(build_system_setting_hit(
                module_id,
                entry,
                icon_image.clone(),
                score,
            ));
        }
    }

    sys_hits.sort_by_key(|h| std::cmp::Reverse(h.score));
    sys_hits.truncate(limit);
    sys_hits
}

fn build_system_setting_hit(
    module_id: &str,
    entry: &SystemSettingEntry,
    icon_image: Option<PathBuf>,
    score: u32,
) -> QueryHit {
    QueryHit {
        module_id: module_id.into(),
        id: entry.id.clone(),
        icon: "settings".into(),
        icon_image,
        title: entry.title.clone(),
        meta: Some(format!("系统设置 · {}", entry.category)),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("open_sys::{}", entry.id),
            label: "打开系统设置".into(),
            icon: "settings".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![Action {
            id: format!("copy_url::{}", entry.uri),
            label: "复制设置链接".into(),
            icon: "copy".into(),
            shortcut: None,
            requires_confirmation: false,
        }],
    }
}

fn parse_bookmark_prefix(q: &str) -> Option<&str> {
    if q.eq_ignore_ascii_case("bm") || q == "书签" {
        return Some("");
    }
    if let Some(rest) =
        strip_ascii_prefix_ignore_case(q, "bm ").or_else(|| q.strip_prefix("书签 "))
    {
        return Some(rest.trim());
    }
    None
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let len = prefix.len();
    if s.len() >= len && s.is_char_boundary(len) && s[..len].eq_ignore_ascii_case(prefix) {
        Some(&s[len..])
    } else {
        None
    }
}

fn normalize_dir_path(path: &str) -> String {
    path.trim()
        .trim_end_matches(['/', '\\'])
        .to_ascii_lowercase()
}

fn collect_normalized_paths(workspaces: &[WorkspaceItem]) -> HashSet<String> {
    workspaces
        .iter()
        .map(|w| normalize_dir_path(&w.local_path))
        .filter(|p| !p.is_empty())
        .collect()
}

fn build_discovered_projects(
    workspaces: &[WorkspaceItem],
    discovered_raw: Vec<(String, String)>,
) -> Vec<WorkspaceItem> {
    let configured_paths = collect_normalized_paths(workspaces);
    let mut seen_ids = HashSet::new();
    let mut out = Vec::new();

    for (name, full_path) in discovered_raw {
        if configured_paths.contains(&normalize_dir_path(&full_path)) {
            continue;
        }
        let base_slug = project_slug(&name);
        let mut id = format!("proj:{base_slug}");
        let mut suffix = 2usize;
        while !seen_ids.insert(id.clone()) {
            id = format!("proj:{base_slug}-{suffix}");
            suffix += 1;
        }
        out.push(WorkspaceItem::new(id, name, None, full_path));
    }

    out
}

fn project_slug(name: &str) -> String {
    let mut slug = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            slug.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() {
            slug.push('-');
        } else if !ch.is_ascii() {
            slug.push(ch);
        }
    }
    if slug.is_empty() {
        "dir".into()
    } else {
        slug
    }
}

fn shorten_home_path(path: &str) -> String {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    let Some(home) = home else {
        return path.to_string();
    };
    let home_trimmed = home.trim_end_matches(['/', '\\']);
    if home_trimmed.is_empty() {
        return path.to_string();
    }
    if path == home_trimmed {
        return "~".into();
    }
    if let Some(rest) = path.strip_prefix(home_trimmed)
        && (rest.starts_with('/') || rest.starts_with('\\'))
    {
        return format!("~{rest}");
    }
    path.to_string()
}

fn find_macos_app_bundle(bundle_name: &str) -> Option<String> {
    let system_app = Path::new("/Applications").join(bundle_name);
    if system_app.is_dir() {
        return Some(system_app.to_string_lossy().to_string());
    }
    if let Ok(home) = std::env::var("HOME") {
        let user_app = PathBuf::from(home).join("Applications").join(bundle_name);
        if user_app.is_dir() {
            return Some(user_app.to_string_lossy().to_string());
        }
    }
    None
}

fn spawn_antigravity_outcome(local_path: String) -> ActionOutcome {
    if cfg!(target_os = "macos") {
        if let Some(app_path) = find_macos_app_bundle("Antigravity.app") {
            return ActionOutcome::SpawnDetached {
                program: "open".into(),
                args: vec!["-a".into(), app_path, local_path],
            };
        }
        return ActionOutcome::SpawnDetached {
            program: "agy".into(),
            args: vec![local_path],
        };
    }
    ActionOutcome::SpawnDetached {
        program: if cfg!(target_os = "windows") {
            "antigravity.cmd".into()
        } else {
            "agy".into()
        },
        args: vec![local_path],
    }
}

fn spawn_vscode_outcome(local_path: String) -> ActionOutcome {
    if cfg!(target_os = "macos") {
        if let Some(app_path) = find_macos_app_bundle("Visual Studio Code.app") {
            return ActionOutcome::SpawnDetached {
                program: "open".into(),
                args: vec!["-a".into(), app_path, local_path],
            };
        }
        return ActionOutcome::SpawnDetached {
            program: "code".into(),
            args: vec![local_path],
        };
    }
    ActionOutcome::SpawnDetached {
        program: if cfg!(target_os = "windows") {
            "code.cmd".into()
        } else {
            "code".into()
        },
        args: vec![local_path],
    }
}

fn build_quicklink_hit(
    module_id: &str,
    ql: &QuicklinkItem,
    query_arg: Option<&str>,
    score: u32,
) -> QueryHit {
    let (title, resolved_url) = match query_arg {
        Some(arg) => {
            let encoded = encode_url_query(arg);
            let url = ql.url_template.replace("{query}", &encoded);
            (format!("{} · {}", ql.title, arg), url)
        }
        None => {
            let url = if ql.url_template.contains("{query}") {
                ql.url_template
                    .split("/search")
                    .next()
                    .unwrap_or(&ql.url_template)
                    .to_string()
            } else {
                ql.url_template.clone()
            };
            (ql.title.clone(), url)
        }
    };

    QueryHit {
        module_id: module_id.into(),
        id: format!("ql:{}", ql.id),
        icon: "web".into(),
        icon_image: None,
        title,
        meta: Some(
            ql.keyword
                .as_deref()
                .map(|k| format!("快捷网址 · {k}"))
                .unwrap_or_else(|| "快捷网址".into()),
        ),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("open_ql::{}::{}", ql.id, resolved_url),
            label: "浏览器打开".into(),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: Vec::new(),
    }
}

fn encode_url_query(input: &str) -> String {
    let mut out = String::new();
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            other => {
                out.push_str(&format!("%{other:02X}"));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use nookim_sdk::{PermissionReport, TargetPrivilege};

    fn dummy_ctx() -> ModuleContext {
        ModuleContext {
            module_id: "core.launcher".into(),
            data_dir: std::env::temp_dir().join("nookim-launcher-test"),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        }
    }

    #[test]
    fn matches_chinese_pinyin_and_english_fuzzy_apps() {
        let module = LauncherModule::with_custom_apps(
            vec![
                IndexedApp::new("微信", r"C:\WeChat\WeChat.exe", r"C:\WeChat\WeChat.exe", "应用"),
                IndexedApp::new(
                    "Visual Studio Code",
                    r"C:\VSCode\Code.exe",
                    r"C:\VSCode\Code.exe",
                    "应用",
                ),
            ],
            Vec::new(),
            Vec::new(),
        );

        let hits_abbr = module.query(&QueryContext {
            raw_input: "wx".into(),
            clipboard: None,
        });
        assert_eq!(hits_abbr.len(), 1);
        assert_eq!(hits_abbr[0].title, "微信");

        let hits_vsc = module.query(&QueryContext {
            raw_input: "vsc".into(),
            clipboard: None,
        });
        assert_eq!(hits_vsc.len(), 1);
        assert_eq!(hits_vsc[0].title, "Visual Studio Code");
    }

    #[test]
    fn quicklink_query_template_expands_and_executes() {
        let module = LauncherModule::with_custom_apps(
            Vec::new(),
            Vec::new(),
            vec![QuicklinkItem::new(
                "ql.gh",
                "GitHub 搜索",
                "https://github.com/search?q={query}",
                Some("gh".into()),
            )],
        );

        let hits = module.query(&QueryContext {
            raw_input: "gh rust gpui".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "GitHub 搜索 · rust gpui");

        let out = module
            .execute(&hits[0].primary_action.id, Payload::Empty, &dummy_ctx())
            .unwrap();
        match out {
            ActionOutcome::OpenExternalUrl(url) => {
                assert_eq!(url, "https://github.com/search?q=rust+gpui");
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn workspace_exposes_antigravity_vscode_and_terminal_secondary_actions() {
        let module = LauncherModule::with_custom_data(
            Vec::new(),
            vec![WorkspaceItem::new(
                "ws.nookim",
                "桌角项目",
                Some("nk".into()),
                r"D:\project\nookim",
            )],
            vec![WorkspaceItem::new(
                "proj:kite",
                "kite",
                None,
                "/Users/demo/projects/kite",
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );

        let hits = module.query(&QueryContext {
            raw_input: "nk".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].secondary_actions.len(), 4);
        assert_eq!(hits[0].secondary_actions[0].id, "ws_antigravity::ws.nookim");
        assert_eq!(hits[0].secondary_actions[0].label, "在 Antigravity 中打开");
        assert_eq!(hits[0].secondary_actions[1].id, "ws_vscode::ws.nookim");
        assert_eq!(hits[0].secondary_actions[2].id, "ws_terminal::ws.nookim");
        assert_eq!(hits[0].secondary_actions[3].id, "ws_copy_path::ws.nookim");

        let out_agy = module
            .execute(
                &hits[0].secondary_actions[0].id,
                Payload::Empty,
                &dummy_ctx(),
            )
            .unwrap();
        assert!(matches!(out_agy, ActionOutcome::SpawnDetached { .. }));

        let out_vsc = module
            .execute(
                &hits[0].secondary_actions[1].id,
                Payload::Empty,
                &dummy_ctx(),
            )
            .unwrap();
        assert!(matches!(out_vsc, ActionOutcome::SpawnDetached { .. }));

        let proj_hits = module.query(&QueryContext {
            raw_input: "proj kite".into(),
            clipboard: None,
        });
        assert_eq!(proj_hits.len(), 1);
        assert_eq!(proj_hits[0].id, "proj:kite");
        let out_proj = module
            .execute("ws_antigravity::proj:kite", Payload::Empty, &dummy_ctx())
            .unwrap();
        assert!(matches!(out_proj, ActionOutcome::SpawnDetached { .. }));
    }

    #[test]
    fn direct_url_offers_multi_browser_launch_and_executes_actions() {
        let mut chrome_app = IndexedApp::new(
            "Google Chrome",
            "/Applications/Google Chrome.app",
            "/Applications/Google Chrome.app",
            "应用",
        );
        chrome_app.icon_png = Some(PathBuf::from("/tmp/chrome.png"));

        let module = LauncherModule::with_custom_data(
            vec![chrome_app],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![
                InstalledBrowser {
                    id: "chrome".into(),
                    name: "Google Chrome".into(),
                    app_path: "/Applications/Google Chrome.app".into(),
                },
                InstalledBrowser {
                    id: "safari".into(),
                    name: "Safari".into(),
                    app_path: "/Applications/Safari.app".into(),
                },
            ],
            Vec::new(),
        );

        let hits = module.query(&QueryContext {
            raw_input: "dash.cloudflare.com".into(),
            clipboard: None,
        });
        assert!(hits.len() >= 3);
        assert_eq!(hits[0].title, "打开网址 · dash.cloudflare.com");
        assert_eq!(hits[0].score, 1160);
        assert_eq!(
            hits[0].primary_action.id,
            "open_url::https://dash.cloudflare.com"
        );
        assert_eq!(hits[0].secondary_actions.len(), 3);

        assert_eq!(hits[1].title, "用 Google Chrome 打开");
        assert_eq!(hits[1].score, 1150);
        assert_eq!(hits[1].icon_image, Some(PathBuf::from("/tmp/chrome.png")));
        assert_eq!(
            hits[1].primary_action.id,
            "open_url_in::chrome::https://dash.cloudflare.com"
        );

        assert_eq!(hits[2].title, "用 Safari 打开");
        assert_eq!(hits[2].score, 1146);

        let out_default = module
            .execute(&hits[0].primary_action.id, Payload::Empty, &dummy_ctx())
            .unwrap();
        assert!(matches!(
            out_default,
            ActionOutcome::OpenExternalUrl(ref u) if u == "https://dash.cloudflare.com"
        ));

        let out_copy = module
            .execute(
                "copy_url::https://dash.cloudflare.com",
                Payload::Empty,
                &dummy_ctx(),
            )
            .unwrap();
        assert!(matches!(
            out_copy,
            ActionOutcome::CopyToClipboard(ref u) if u == "https://dash.cloudflare.com"
        ));

        let out_browser = module
            .execute(&hits[1].primary_action.id, Payload::Empty, &dummy_ctx())
            .unwrap();
        assert!(matches!(out_browser, ActionOutcome::SpawnDetached { .. }));
    }

    #[test]
    fn bookmarks_support_unprefixed_fusion_bm_prefix_pinyin_and_execution() {
        let module = LauncherModule::with_custom_data(
            vec![IndexedApp::new(
                "Safari",
                "/Applications/Safari.app",
                "/Applications/Safari.app",
                "应用",
            )],
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![InstalledBrowser {
                id: "chrome".into(),
                name: "Google Chrome".into(),
                app_path: "/Applications/Google Chrome.app".into(),
            }],
            vec![
                BookmarkEntry::new(
                    "Cloudflare 控制台",
                    "https://dash.cloudflare.com/",
                    "",
                    "Chrome",
                ),
                BookmarkEntry::new("GPUI 文档", "https://docs.rs/gpui", "Rust 生态", "ego"),
            ],
        );

        let fused = module.query(&QueryContext {
            raw_input: "gpuiwd".into(),
            clipboard: None,
        });
        assert_eq!(fused.len(), 1);
        assert_eq!(fused[0].title, "GPUI 文档");
        assert_eq!(fused[0].icon, "bookmark");
        assert_eq!(
            fused[0].meta.as_deref(),
            Some("书签 · ego · Rust 生态 · docs.rs")
        );
        assert_eq!(fused[0].secondary_actions.len(), 2);

        let bm_by_url_path = module.query(&QueryContext {
            raw_input: "docs.rs/gpui".into(),
            clipboard: None,
        });
        assert!(
            bm_by_url_path.iter().any(|h| h.title == "GPUI 文档"),
            "expected bookmark matched by full url path"
        );

        let bm_all = module.query(&QueryContext {
            raw_input: "bm".into(),
            clipboard: None,
        });
        assert_eq!(bm_all.len(), 2);

        let bm_url_prefix = module.query(&QueryContext {
            raw_input: "bm /gpui".into(),
            clipboard: None,
        });
        assert_eq!(bm_url_prefix.len(), 1);
        assert_eq!(bm_url_prefix[0].title, "GPUI 文档");

        let bm_filtered = module.query(&QueryContext {
            raw_input: "bm kzt".into(),
            clipboard: None,
        });
        assert_eq!(bm_filtered.len(), 1);
        assert_eq!(bm_filtered[0].title, "Cloudflare 控制台");
        assert_eq!(
            bm_filtered[0].meta.as_deref(),
            Some("书签 · Chrome · dash.cloudflare.com")
        );

        let out = module
            .execute(
                &bm_filtered[0].primary_action.id,
                Payload::Empty,
                &dummy_ctx(),
            )
            .unwrap();
        assert!(matches!(
            out,
            ActionOutcome::OpenExternalUrl(ref u) if u == "https://dash.cloudflare.com/"
        ));
    }

    #[test]
    fn unprefixed_numeric_query_skips_url_ip_match_but_keeps_title_match() {
        let module = LauncherModule::with_custom_data(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![
                BookmarkEntry::new("内网监控", "http://10.126.126.103:3000/dashboard", "运维", "Chrome"),
                BookmarkEntry::new("测试环境", "http://10.126.126.103:8080/login", "运维", "Chrome"),
                BookmarkEntry::new("构建平台", "http://10.126.126.103:9000/ci", "运维", "Chrome"),
                BookmarkEntry::new("网关控制台", "http://10.126.126.103:9443/admin", "运维", "Chrome"),
                BookmarkEntry::new("10086 网上营业厅", "https://service.example.com", "常用", "Chrome"),
            ],
        );

        let numeric_hits = module.query(&QueryContext {
            raw_input: "10".into(),
            clipboard: None,
        });
        assert_eq!(numeric_hits.len(), 1);
        assert_eq!(numeric_hits[0].title, "10086 网上营业厅");

        let bm_ip_hits = module.query(&QueryContext {
            raw_input: "bm 103".into(),
            clipboard: None,
        });
        assert_eq!(bm_ip_hits.len(), 4);
        assert!(bm_ip_hits.iter().all(|h| h.icon == "bookmark"));

        let zh_prefix_hits = module.query(&QueryContext {
            raw_input: "书签 103".into(),
            clipboard: None,
        });
        assert_eq!(zh_prefix_hits.len(), 4);
        assert!(zh_prefix_hits.iter().all(|h| h.icon == "bookmark"));

        let title_hits = module.query(&QueryContext {
            raw_input: "内网监控".into(),
            clipboard: None,
        });
        assert_eq!(title_hits.len(), 1);
        assert_eq!(title_hits[0].title, "内网监控");
    }

    #[test]
    fn unprefixed_bookmarks_capped_at_three_while_bm_prefix_allows_more() {
        let bookmarks: Vec<BookmarkEntry> = (1..=6)
            .map(|i| {
                BookmarkEntry::new(
                    format!("Docs 指南 {i}"),
                    format!("https://docs.example.com/guide-{i}"),
                    "文档",
                    "Chrome",
                )
            })
            .collect();
        let module = LauncherModule::with_custom_data(
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            bookmarks,
        );

        let unprefixed = module.query(&QueryContext {
            raw_input: "docs".into(),
            clipboard: None,
        });
        let unprefixed_bm_count = unprefixed.iter().filter(|h| h.icon == "bookmark").count();
        assert_eq!(unprefixed_bm_count, 3);

        let prefixed = module.query(&QueryContext {
            raw_input: "bm docs".into(),
            clipboard: None,
        });
        assert_eq!(prefixed.len(), 6);
        assert!(prefixed.iter().all(|h| h.icon == "bookmark"));
    }

    #[test]
    fn system_settings_search_matches_chinese_pinyin_synonym_and_prefix() {
        let module = LauncherModule::with_custom_apps(Vec::new(), Vec::new(), Vec::new());

        let exact = module.query(&QueryContext {
            raw_input: "默认浏览器设置".into(),
            clipboard: None,
        });
        assert!(!exact.is_empty());
        assert_eq!(exact[0].title, "默认浏览器设置");
        assert_eq!(exact[0].id, "sys:default-browser");

        let partial = module.query(&QueryContext {
            raw_input: "默认浏览器".into(),
            clipboard: None,
        });
        assert!(!partial.is_empty());
        assert_eq!(partial[0].title, "默认浏览器设置");

        let abbr = module.query(&QueryContext {
            raw_input: "mrllq".into(),
            clipboard: None,
        });
        assert!(abbr.iter().any(|h| h.id == "sys:default-browser"));

        let synonym = module.query(&QueryContext {
            raw_input: "proxy".into(),
            clipboard: None,
        });
        assert!(synonym.iter().any(|h| h.id == "sys:network-proxy"));

        let prefixed = module.query(&QueryContext {
            raw_input: "sys 蓝牙".into(),
            clipboard: None,
        });
        assert!(!prefixed.is_empty());
        assert_eq!(prefixed[0].id, "sys:bluetooth");

        let out = module
            .execute(&exact[0].primary_action.id, Payload::Empty, &dummy_ctx())
            .unwrap();
        match out {
            ActionOutcome::OpenExternalUrl(uri) => {
                if cfg!(target_os = "macos") {
                    assert!(uri.starts_with("x-apple.systempreferences:"));
                } else if cfg!(target_os = "windows") {
                    assert!(uri.starts_with("ms-settings:"));
                }
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
}
