use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use pinyin::ToPinyin;

#[derive(Debug, Clone)]
pub struct IndexedApp {
    pub id: String,
    pub name: String,
    pub alias: Option<String>,
    pub launch_target: String,
    pub icon_source: String,
    pub icon_png: Option<PathBuf>,
    pub source_label: String,
    pub full_pinyin: String,
    pub abbr_pinyin: String,
}

impl IndexedApp {
    pub fn new(
        name: impl Into<String>,
        launch_target: impl Into<String>,
        icon_source: impl Into<String>,
        source_label: impl Into<String>,
    ) -> Self {
        Self::with_alias(name, None, launch_target, icon_source, source_label)
    }

    pub fn with_alias(
        name: impl Into<String>,
        alias: Option<String>,
        launch_target: impl Into<String>,
        icon_source: impl Into<String>,
        source_label: impl Into<String>,
    ) -> Self {
        let name = name.into();
        let launch_target = launch_target.into();
        let icon_source = icon_source.into();
        let source_label = source_label.into();
        let (full_pinyin, abbr_pinyin) = build_pinyin_keys(&name);
        let id_seed = alias.as_deref().unwrap_or(&name);
        let id = format!("app:{}", id_seed.to_ascii_lowercase());
        Self {
            id,
            name,
            alias,
            launch_target,
            icon_source,
            icon_png: None,
            source_label,
            full_pinyin,
            abbr_pinyin,
        }
    }
}

pub fn build_pinyin_keys(text: &str) -> (String, String) {
    let mut full = String::new();
    let mut abbr = String::new();
    for ch in text.chars() {
        if let Some(py) = ch.to_pinyin() {
            let plain = py.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                abbr.push(first);
            }
        } else if ch.is_ascii_alphanumeric() {
            let lower = ch.to_ascii_lowercase();
            full.push(lower);
            abbr.push(lower);
        }
    }
    (full, abbr)
}

/// 根据图标来源路径 + 文件修改时间生成稳定的 64 位 FNV-1a 哈希缓存文件名。
pub fn icon_cache_path(cache_dir: &Path, icon_source: &str) -> PathBuf {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in icon_source.as_bytes() {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    if !icon_source.starts_with("shell:")
        && let Ok(meta) = fs::metadata(icon_source)
        && let Ok(modified) = meta.modified()
        && let Ok(dur) = modified.duration_since(UNIX_EPOCH)
    {
        for b in dur.as_secs().to_le_bytes() {
            hash ^= b as u64;
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    cache_dir.join(format!("{hash:016x}.png"))
}

/// 返回需要用 `notify` 实时监听变更的系统应用目录列表（Windows 开始菜单/桌面；macOS /Applications）。
pub fn watched_app_directories() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    #[cfg(target_os = "windows")]
    {
        if let Ok(appdata) = std::env::var("APPDATA") {
            let p = PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs");
            if p.exists() {
                dirs.push(p);
            }
        }
        if let Ok(programdata) = std::env::var("ProgramData") {
            let p = PathBuf::from(programdata).join(r"Microsoft\Windows\Start Menu\Programs");
            if p.exists() {
                dirs.push(p);
            }
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            let p = PathBuf::from(profile).join("Desktop");
            if p.exists() {
                dirs.push(p);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        for p in ["/Applications", "/System/Applications"] {
            let path = PathBuf::from(p);
            if path.exists() {
                dirs.push(path);
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            let p = PathBuf::from(home).join("Applications");
            if p.exists() {
                dirs.push(p);
            }
        }
    }
    dirs
}

/// 扫描当前操作系统上的全部已安装应用：
/// - Windows：开始菜单 `.lnk` + 桌面快捷方式 + `shell:AppsFolder`（微软商店 UWP / MSIX / 系统应用）
/// - macOS：`/Applications` + `/System/Applications` + `~/Applications`
pub fn scan_installed_apps() -> Vec<IndexedApp> {
    #[cfg(target_os = "windows")]
    {
        scan_windows_apps()
    }
    #[cfg(target_os = "macos")]
    {
        scan_macos_apps()
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        Vec::new()
    }
}

#[cfg(target_os = "windows")]
fn scan_windows_apps() -> Vec<IndexedApp> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    // 1) Windows 开始菜单与桌面（经典 Win32 / Electron 应用）
    let mut roots: Vec<(PathBuf, &'static str, usize)> = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push((
            PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"),
            "应用",
            4,
        ));
    }
    if let Ok(programdata) = std::env::var("ProgramData") {
        roots.push((
            PathBuf::from(programdata).join(r"Microsoft\Windows\Start Menu\Programs"),
            "应用",
            4,
        ));
    }
    if let Ok(profile) = std::env::var("USERPROFILE") {
        roots.push((PathBuf::from(profile).join("Desktop"), "桌面快捷", 1));
    }

    for (root, source, max_depth) in roots {
        if root.exists() {
            walk_windows_dir(&root, source, max_depth, 0, &mut seen, &mut apps);
        }
    }

    // 2) Windows 原生 shell:AppsFolder（补齐微软商店 UWP / MSIX / Windows 内置应用）
    for platform_app in nookim_platform::discover_platform_apps() {
        let key = platform_app.name.to_ascii_lowercase();
        if seen.insert(key) {
            apps.push(IndexedApp::new(
                platform_app.name,
                platform_app.launch_target,
                platform_app.icon_source,
                platform_app.source_label,
            ));
        }
    }

    // 3) 常用系统入口兜底（不覆盖已被上面扫描到的完整条目）
    let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let sys32 = PathBuf::from(&sys_root).join("System32");
    let builtins = [
        ("计算器", sys32.join("calc.exe"), "系统工具"),
        ("记事本", sys32.join("notepad.exe"), "系统工具"),
        ("任务管理器", sys32.join("Taskmgr.exe"), "系统工具"),
        ("控制面板", sys32.join("control.exe"), "系统工具"),
    ];
    for (name, path, source) in builtins {
        let key = name.to_ascii_lowercase();
        if seen.insert(key) {
            let p = path.to_string_lossy().to_string();
            apps.push(IndexedApp::new(name, p.clone(), p, source));
        }
    }

    apps
}

#[cfg(target_os = "windows")]
fn walk_windows_dir(
    dir: &Path,
    source: &str,
    max_depth: usize,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<IndexedApp>,
) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            walk_windows_dir(&path, source, max_depth, depth + 1, seen, out);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if !ext.eq_ignore_ascii_case("lnk") && !ext.eq_ignore_ascii_case("exe") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let clean_name = stem.trim();
        if clean_name.is_empty() || should_skip_shortcut(clean_name) {
            continue;
        }
        let dedup_key = clean_name.to_ascii_lowercase();
        if seen.insert(dedup_key) {
            let target = path.to_string_lossy().to_string();
            out.push(IndexedApp::new(clean_name, target.clone(), target, source));
        }
    }
}

#[cfg(target_os = "windows")]
fn should_skip_shortcut(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let skip_tokens = [
        "uninstall",
        "卸载",
        "readme",
        "read me",
        "license",
        "manual",
        "documentation",
        "release notes",
        "changelog",
        "website",
        "visit ",
        "help",
        "帮助",
    ];
    skip_tokens.iter().any(|tok| lower.contains(tok))
}

#[cfg(target_os = "macos")]
fn scan_macos_apps() -> Vec<IndexedApp> {
    let mut apps = Vec::new();
    let mut seen = HashSet::new();

    let finder = PathBuf::from("/System/Library/CoreServices/Finder.app");
    if finder.exists() {
        push_macos_app_bundle(&finder, &mut seen, &mut apps);
    }

    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }

    for root in roots {
        walk_macos_app_dir(&root, 2, 0, &mut seen, &mut apps);
    }
    apps
}

#[cfg(target_os = "macos")]
fn walk_macos_app_dir(
    dir: &Path,
    max_depth: usize,
    depth: usize,
    seen: &mut HashSet<String>,
    out: &mut Vec<IndexedApp>,
) {
    if depth > max_depth {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir()
            && path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
        {
            push_macos_app_bundle(&path, seen, out);
        } else if depth < max_depth && path.is_dir() {
            walk_macos_app_dir(&path, max_depth, depth + 1, seen, out);
        }
    }
}

#[cfg(target_os = "macos")]
fn push_macos_app_bundle(path: &Path, seen: &mut HashSet<String>, out: &mut Vec<IndexedApp>) {
    let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
        return;
    };
    let dedup_key = path.to_string_lossy().to_ascii_lowercase();
    if !seen.insert(dedup_key) {
        return;
    }
    let target = path.to_string_lossy().to_string();
    let localized = nookim_platform::localized_app_display_name(path);
    let (display_name, alias) = match localized {
        Some(loc) if !loc.eq_ignore_ascii_case(stem) => (loc, Some(stem.to_string())),
        _ => (stem.to_string(), None),
    };
    out.push(IndexedApp::with_alias(
        display_name,
        alias,
        target.clone(),
        target,
        "应用",
    ));
}
