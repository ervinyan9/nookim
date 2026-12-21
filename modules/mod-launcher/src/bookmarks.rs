use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::scanner::build_pinyin_keys;

const BOOKMARK_STAT_INTERVAL: Duration = Duration::from_secs(8);

/// 本机已安装且可直接拉起打开指定 URL 的浏览器描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledBrowser {
    pub id: String,
    pub name: String,
    pub app_path: String,
}

/// 单条标准化只读书签索引项（预计算拼音全拼/首字母与域名，微秒级融合匹配）。
#[derive(Debug, Clone)]
pub struct BookmarkEntry {
    pub id: String,
    pub title: String,
    pub url: String,
    pub host: String,
    pub folder: String,
    pub browser_label: String,
    pub full_pinyin: String,
    pub abbr_pinyin: String,
}

impl BookmarkEntry {
    pub fn new(
        title: impl Into<String>,
        url: impl Into<String>,
        folder: impl Into<String>,
        browser_label: impl Into<String>,
    ) -> Self {
        let raw_title = title.into();
        let url = url.into();
        let host = extract_url_host(&url);
        let clean_title = if raw_title.trim().is_empty() {
            host.clone()
        } else {
            raw_title.trim().to_string()
        };
        let (full_pinyin, abbr_pinyin) = build_pinyin_keys(&clean_title);
        let id = format!("bm:{:016x}", fnv1a_64(url.as_bytes()));
        Self {
            id,
            title: clean_title,
            url,
            host,
            folder: folder.into(),
            browser_label: browser_label.into(),
            full_pinyin,
            abbr_pinyin,
        }
    }
}

/// 基于文件 `mtime` 的零写入增量书签缓存。
#[derive(Default)]
pub struct BookmarkCache {
    entries: Vec<BookmarkEntry>,
    tracked_files: Vec<(PathBuf, &'static str, Option<SystemTime>)>,
    last_checked: Option<Instant>,
    initialized: bool,
}

impl BookmarkCache {
    pub fn entries(&self) -> &[BookmarkEntry] {
        &self.entries
    }

    #[cfg(test)]
    pub fn with_entries(entries: Vec<BookmarkEntry>) -> Self {
        Self {
            entries,
            tracked_files: Vec::new(),
            last_checked: Some(Instant::now()),
            initialized: true,
        }
    }

    /// 首次加载或按 8s 节流检查各浏览器 `Bookmarks` 文件 `mtime` 变更，仅在文件实际更新时增量重解析。
    pub fn refresh_if_needed(&mut self) -> bool {
        if self.initialized
            && let Some(last) = self.last_checked
            && last.elapsed() < BOOKMARK_STAT_INTERVAL
        {
            return false;
        }
        self.last_checked = Some(Instant::now());

        let candidates = discover_bookmark_files();
        let mut next_tracked = Vec::with_capacity(candidates.len());
        for (path, label) in candidates {
            let mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
            next_tracked.push((path, label, mtime));
        }

        if self.initialized && next_tracked == self.tracked_files {
            return false;
        }

        let mut loaded = Vec::new();
        let mut seen_urls = HashSet::new();
        for (path, label, mtime) in &next_tracked {
            if mtime.is_none() {
                continue;
            }
            if let Ok(raw) = fs::read_to_string(path) {
                parse_chromium_bookmarks_str(&raw, label, &mut seen_urls, &mut loaded);
            }
        }

        self.tracked_files = next_tracked;
        self.entries = loaded;
        self.initialized = true;
        true
    }
}

/// 探测本机实际可启动的浏览器列表（自动排除损坏的替身文件）。
pub fn discover_installed_browsers() -> Vec<InstalledBrowser> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();

    #[cfg(target_os = "macos")]
    {
        let mut roots = vec![PathBuf::from("/Applications")];
        if let Ok(home) = std::env::var("HOME") {
            roots.push(PathBuf::from(home).join("Applications"));
        }
        let known: &[(&str, &str, &str)] = &[
            ("chrome", "Google Chrome", "Google Chrome.app"),
            ("edge", "Microsoft Edge", "Microsoft Edge.app"),
            ("ego", "ego lite", "ego lite.app"),
            ("safari", "Safari", "Safari.app"),
            ("doubao", "豆包浏览器", "豆包浏览器.app"),
            ("doubao", "豆包浏览器", "Doubao.app"),
            ("arc", "Arc", "Arc.app"),
            ("brave", "Brave", "Brave Browser.app"),
            ("firefox", "Firefox", "Firefox.app"),
        ];
        for (id, name, bundle_name) in known {
            if seen_ids.contains(*id) {
                continue;
            }
            for root in &roots {
                let candidate = root.join(bundle_name);
                if candidate.is_dir() {
                    seen_ids.insert(*id);
                    out.push(InstalledBrowser {
                        id: (*id).to_string(),
                        name: (*name).to_string(),
                        app_path: candidate.to_string_lossy().to_string(),
                    });
                    break;
                }
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        let mut bases = Vec::new();
        for env_key in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            if let Ok(val) = std::env::var(env_key) {
                bases.push(PathBuf::from(val));
            }
        }
        let known: &[(&str, &str, &str)] = &[
            ("chrome", "Google Chrome", r"Google\Chrome\Application\chrome.exe"),
            ("edge", "Microsoft Edge", r"Microsoft\Edge\Application\msedge.exe"),
            ("doubao", "豆包浏览器", r"Doubao\Application\Doubao.exe"),
            ("brave", "Brave", r"BraveSoftware\Brave-Browser\Application\brave.exe"),
            ("firefox", "Firefox", r"Mozilla Firefox\firefox.exe"),
        ];
        for (id, name, rel_exe) in known {
            if seen_ids.contains(*id) {
                continue;
            }
            for base in &bases {
                let candidate = base.join(rel_exe);
                if candidate.is_file() {
                    seen_ids.insert(*id);
                    out.push(InstalledBrowser {
                        id: (*id).to_string(),
                        name: (*name).to_string(),
                        app_path: candidate.to_string_lossy().to_string(),
                    });
                    break;
                }
            }
        }
    }

    out
}

/// 扫描本机常见项目根目录（如 `~/projects`、`~/Developer`、`~/code`）下的一级子项目文件夹。
pub fn discover_local_project_dirs() -> Vec<(String, String)> {
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    let Some(home) = home else {
        return Vec::new();
    };
    let home_path = PathBuf::from(home);
    let candidate_roots = ["projects", "Developer", "code", "workspace"];
    let mut found = Vec::new();
    let mut seen_paths = HashSet::new();

    for root_name in candidate_roots {
        let root = home_path.join(root_name);
        if !root.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        let mut dir_entries: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dir_entries.sort();

        for path in dir_entries {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.')
                || name.starts_with("_archive")
                || matches!(name, "node_modules" | "target" | "dist" | "vendor")
            {
                continue;
            }
            let full_str = path.to_string_lossy().to_string();
            let dedup = full_str.to_ascii_lowercase();
            if seen_paths.insert(dedup) {
                found.push((name.to_string(), full_str));
            }
        }
    }
    found
}

fn discover_bookmark_files() -> Vec<(PathBuf, &'static str)> {
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    #[cfg(target_os = "macos")]
    if let Ok(home) = std::env::var("HOME") {
        let sup = PathBuf::from(home).join("Library/Application Support");
        let roots: &[(&str, &'static str)] = &[
            ("Google/Chrome", "Chrome"),
            ("Microsoft Edge", "Edge"),
            ("Citro Labs/ego lite", "ego"),
            ("Doubao", "豆包"),
            ("Samantha", "豆包"),
            ("Arc/User Data", "Arc"),
            ("BraveSoftware/Brave-Browser", "Brave"),
            ("Qianwen", "千问"),
        ];
        for (rel, label) in roots {
            collect_chromium_profile_bookmarks(&sup.join(rel), label, &mut seen, &mut files);
        }
    }

    #[cfg(target_os = "windows")]
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let sup = PathBuf::from(local_app_data);
        let roots: &[(&str, &'static str)] = &[
            (r"Google\Chrome\User Data", "Chrome"),
            (r"Microsoft\Edge\User Data", "Edge"),
            (r"Doubao\User Data", "豆包"),
            (r"BraveSoftware\Brave-Browser\User Data", "Brave"),
        ];
        for (rel, label) in roots {
            collect_chromium_profile_bookmarks(&sup.join(rel), label, &mut seen, &mut files);
        }
    }

    files
}

fn collect_chromium_profile_bookmarks(
    browser_root: &Path,
    label: &'static str,
    seen: &mut HashSet<PathBuf>,
    out: &mut Vec<(PathBuf, &'static str)>,
) {
    let mut profile_dirs = vec![
        browser_root.join("Default"),
        browser_root.join("Profile 1"),
        browser_root.join("Profile 2"),
        browser_root.join("Profile 3"),
    ];
    if let Ok(entries) = fs::read_dir(browser_root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|s| s.to_str())
                && (name == "Default" || name.starts_with("Profile "))
            {
                profile_dirs.push(p);
            }
        }
    }
    for prof in profile_dirs {
        let bm = prof.join("Bookmarks");
        if bm.is_file() && seen.insert(bm.clone()) {
            out.push((bm, label));
        }
    }
}

/// 解析 Chromium 标准 `Bookmarks` JSON 树（只提取 `http://` 与 `https://` 安全链接，按标准化 URL 去重）。
pub fn parse_chromium_bookmarks_str(
    json_raw: &str,
    browser_label: &str,
    seen_urls: &mut HashSet<String>,
    out: &mut Vec<BookmarkEntry>,
) {
    let Ok(val) = serde_json::from_str::<Value>(json_raw) else {
        return;
    };
    let Some(roots) = val.get("roots").and_then(Value::as_object) else {
        return;
    };

    // 固定按 bookmark_bar -> other -> synced 顺序遍历，确保书签栏高频条目优先保留
    for key in ["bookmark_bar", "other", "synced"] {
        if let Some(node) = roots.get(key) {
            walk_bookmark_node(node, "", true, browser_label, seen_urls, out);
        }
    }
    for (key, node) in roots {
        if !matches!(key.as_str(), "bookmark_bar" | "other" | "synced") {
            walk_bookmark_node(node, "", true, browser_label, seen_urls, out);
        }
    }
}

fn walk_bookmark_node(
    node: &Value,
    folder_prefix: &str,
    is_root_container: bool,
    browser_label: &str,
    seen_urls: &mut HashSet<String>,
    out: &mut Vec<BookmarkEntry>,
) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let node_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    let name = obj.get("name").and_then(Value::as_str).unwrap_or("").trim();

    if node_type == "url" {
        let Some(url) = obj.get("url").and_then(Value::as_str) else {
            return;
        };
        let url_trimmed = url.trim();
        if !url_trimmed.starts_with("http://") && !url_trimmed.starts_with("https://") {
            return;
        }
        let norm_key = normalize_url_for_dedup(url_trimmed);
        if seen_urls.insert(norm_key) {
            out.push(BookmarkEntry::new(
                name,
                url_trimmed,
                folder_prefix,
                browser_label,
            ));
        }
        return;
    }

    if let Some(children) = obj.get("children").and_then(Value::as_array) {
        let next_folder = if is_root_container || name.is_empty() {
            folder_prefix.to_string()
        } else if folder_prefix.is_empty() {
            name.to_string()
        } else {
            format!("{folder_prefix} / {name}")
        };
        for child in children {
            walk_bookmark_node(child, &next_folder, false, browser_label, seen_urls, out);
        }
    }
}

fn normalize_url_for_dedup(url: &str) -> String {
    url.trim().trim_end_matches('/').to_string()
}

pub fn extract_url_host(url: &str) -> String {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme)
        .trim_start_matches("www.")
        .to_ascii_lowercase()
}

/// 严格无误报识别用户输入/粘贴的 URL 或常见域名（如 `https://...`、`github.com/zed`、`localhost:3000`），
/// 绝不误触发 `main.rs`、`Cargo.toml`、`1.5` 等代码文件名或算式。
pub fn parse_direct_url_input(raw: &str) -> Option<(String, String)> {
    let s = raw.trim();
    if s.is_empty() || s.chars().any(char::is_whitespace) {
        return None;
    }

    // 1) 显式 http:// 或 https://
    if let Some(rest) = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
    {
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if is_valid_host_or_local(host) {
            return Some((s.to_string(), host.to_ascii_lowercase()));
        }
        return None;
    }

    // 2) localhost 或局域网 IPv4（如 localhost:5173、127.0.0.1:8080/api）
    let host_part = s.split(['/', '?', '#']).next().unwrap_or("");
    let (host_only, port_ok) = split_host_and_optional_port(host_part)?;
    if !port_ok {
        return None;
    }

    if host_only.eq_ignore_ascii_case("localhost") || is_ipv4_address(host_only) {
        let full = format!("http://{s}");
        return Some((full, host_part.to_ascii_lowercase()));
    }

    // 3) 裸域名或域名+路径（要求合法域名标签 + 明确 Web 顶级域名，避免误伤 main.rs / build.sh）
    if !host_only.contains('.') || host_only.starts_with('.') || host_only.ends_with('.') {
        return None;
    }
    let labels: Vec<&str> = host_only.split('.').collect();
    if labels.len() < 2 || !labels.iter().all(|l| is_valid_domain_label(l)) {
        return None;
    }
    let tld = labels.last().copied().unwrap_or("").to_ascii_lowercase();
    let has_path_or_www = s.contains('/') || host_only.to_ascii_lowercase().starts_with("www.");

    const UNAMBIGUOUS_WEB_TLDS: &[&str] = &[
        "com", "cn", "org", "net", "io", "dev", "ai", "app", "co", "me", "hk", "tw", "jp", "uk",
        "de", "fr", "edu", "gov", "cloud", "online", "site", "tech", "xyz", "top", "gg", "tv",
        "info", "design", "page", "tools", "vercel", "workers",
    ];
    const PATH_REQUIRED_TLDS: &[&str] = &["rs", "sh", "cc", "go", "py", "md"];

    let recognized = UNAMBIGUOUS_WEB_TLDS.contains(&tld.as_str())
        || (has_path_or_www && PATH_REQUIRED_TLDS.contains(&tld.as_str()));
    if !recognized {
        return None;
    }

    let full = format!("https://{s}");
    Some((full, host_part.to_ascii_lowercase()))
}

fn is_valid_host_or_local(host_port: &str) -> bool {
    let Some((host, port_ok)) = split_host_and_optional_port(host_port) else {
        return false;
    };
    if !port_ok || host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") || is_ipv4_address(host) {
        return true;
    }
    host.contains('.') && host.split('.').all(is_valid_domain_label)
}

fn split_host_and_optional_port(host_port: &str) -> Option<(&str, bool)> {
    if host_port.is_empty() {
        return None;
    }
    if let Some((h, p)) = host_port.rsplit_once(':') {
        if h.is_empty() || p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return Some((host_port, false));
        }
        let port_ok = p.parse::<u16>().is_ok_and(|port| port > 0);
        Some((h, port_ok))
    } else {
        Some((host_port, true))
    }
}

fn is_ipv4_address(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.parse::<u8>().is_ok())
}

fn is_valid_domain_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chromium_bookmarks_and_deduplicates_urls() {
        let sample = r#"{
            "roots": {
                "bookmark_bar": {
                    "type": "folder",
                    "name": "书签栏",
                    "children": [
                        {
                            "type": "url",
                            "name": "Cloudflare 控制台",
                            "url": "https://dash.cloudflare.com/"
                        },
                        {
                            "type": "folder",
                            "name": "Rust 生态",
                            "children": [
                                {
                                    "type": "url",
                                    "name": "GPUI 文档",
                                    "url": "https://docs.rs/gpui"
                                },
                                {
                                    "type": "url",
                                    "name": "忽略脚本书签",
                                    "url": "javascript:void(0)"
                                }
                            ]
                        }
                    ]
                },
                "other": {
                    "type": "folder",
                    "name": "其他书签",
                    "children": [
                        {
                            "type": "url",
                            "name": "重复的 Cloudflare",
                            "url": "https://dash.cloudflare.com"
                        }
                    ]
                }
            }
        }"#;

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        parse_chromium_bookmarks_str(sample, "ego", &mut seen, &mut out);

        assert_eq!(out.len(), 2);
        assert_eq!(out[0].title, "Cloudflare 控制台");
        assert_eq!(out[0].host, "dash.cloudflare.com");
        assert_eq!(out[0].folder, "");
        assert_eq!(out[0].browser_label, "ego");

        assert_eq!(out[1].title, "GPUI 文档");
        assert_eq!(out[1].folder, "Rust 生态");
        assert!(out[1].abbr_pinyin.contains("gpuiwd"));
    }

    #[test]
    fn url_detector_recognizes_urls_and_rejects_code_filenames_or_math() {
        assert_eq!(
            parse_direct_url_input("https://github.com/anthropics"),
            Some(("https://github.com/anthropics".into(), "github.com".into()))
        );
        assert_eq!(
            parse_direct_url_input("dash.cloudflare.com"),
            Some((
                "https://dash.cloudflare.com".into(),
                "dash.cloudflare.com".into()
            ))
        );
        assert_eq!(
            parse_direct_url_input("localhost:5173/ preview".trim_end_matches(" preview")),
            Some(("http://localhost:5173/".into(), "localhost:5173".into()))
        );
        assert_eq!(
            parse_direct_url_input("docs.rs/gpui"),
            Some(("https://docs.rs/gpui".into(), "docs.rs".into()))
        );

        // 绝不误判代码文件名、算式与普通词组
        assert_eq!(parse_direct_url_input("main.rs"), None);
        assert_eq!(parse_direct_url_input("Cargo.toml"), None);
        assert_eq!(parse_direct_url_input("build.sh"), None);
        assert_eq!(parse_direct_url_input("12.5 * 4"), None);
        assert_eq!(parse_direct_url_input("wx"), None);
    }
}
