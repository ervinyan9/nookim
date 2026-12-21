use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::{
    CONFIG_SCHEMA_VERSION, ConfigError, ConfigExportBundle, ConfigResult, ConfigService,
    ImportReport, LogicalWorkspace, write_json_atomic,
};

pub const DEFAULT_BUNDLE_FILENAME: &str = "nookim-config-bundle.json";

/// Summary returned after exporting a cross-device configuration bundle to disk.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportSummary {
    pub path: PathBuf,
    pub schema_version: u32,
    pub os: String,
    pub workspaces_count: usize,
    pub quicklinks_count: usize,
    pub hotkeys_count: usize,
    pub excluded_device_and_secrets: bool,
}

/// Non-mutating preview of a configuration bundle file before importing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BundlePreview {
    pub schema_version: u32,
    pub source_os: String,
    pub target_os_matches: bool,
    pub theme: String,
    pub workspaces_count: usize,
    pub quicklinks_count: usize,
    pub hotkeys_count: usize,
    pub missing_workspaces: Vec<LogicalWorkspace>,
}

/// Unresolved logical workspace paired with auto-detected local candidate directories.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnresolvedWorkspaceInfo {
    pub id: String,
    pub label: String,
    pub alias: Option<String>,
    pub candidate_paths: Vec<PathBuf>,
}

impl ConfigService {
    /// Returns the default export/import bundle path:
    /// `%USERPROFILE%\Desktop\nookim-config-bundle.json` on Windows,
    /// `$HOME/Desktop/nookim-config-bundle.json` on macOS/Unix,
    /// falling back to `<config_dir>/nookim-config-bundle.json`.
    pub fn default_bundle_path(&self) -> PathBuf {
        if let Some(home) = current_home_dir() {
            return home.join("Desktop").join(DEFAULT_BUNDLE_FILENAME);
        }
        self.dir.join(DEFAULT_BUNDLE_FILENAME)
    }

    /// Exports strictly `Shared` + `Platform` configuration (never `Device` paths or `Secrets`)
    /// to `path` as atomic pretty-printed JSON, creating parent directories if needed.
    pub fn export_bundle_to_file(&self, path: &Path) -> ConfigResult<ExportSummary> {
        let bundle = self.export_bundle();
        write_json_atomic(path, &bundle)?;

        Ok(ExportSummary {
            path: path.to_path_buf(),
            schema_version: bundle.schema_version,
            os: bundle.platform.os,
            workspaces_count: bundle.shared.workspaces.len(),
            quicklinks_count: bundle.shared.quicklinks.len(),
            hotkeys_count: bundle.platform.hotkeys.len(),
            excluded_device_and_secrets: true,
        })
    }

    /// Reads and validates a bundle file without mutating current configuration,
    /// reporting which logical workspaces lack a valid local directory binding.
    pub fn preview_bundle_file(&self, path: &Path) -> ConfigResult<BundlePreview> {
        let bundle = read_and_validate_bundle(path)?;
        let target_os_matches = bundle.platform.os.eq_ignore_ascii_case(&self.os_key);
        let missing_workspaces = bundle
            .shared
            .workspaces
            .iter()
            .filter(|ws| !self.has_valid_local_binding(&ws.id))
            .cloned()
            .collect();

        Ok(BundlePreview {
            schema_version: bundle.schema_version,
            source_os: bundle.platform.os,
            target_os_matches,
            theme: bundle.shared.theme,
            workspaces_count: bundle.shared.workspaces.len(),
            quicklinks_count: bundle.shared.quicklinks.len(),
            hotkeys_count: bundle.platform.hotkeys.len(),
            missing_workspaces,
        })
    }

    /// Loads a bundle file from disk, validates it, and applies it via `import_bundle`.
    pub fn import_bundle_from_file(&mut self, path: &Path) -> ConfigResult<ImportReport> {
        let bundle = read_and_validate_bundle(path)?;
        self.import_bundle(bundle)
    }

    /// Validates that `workspace_id` exists in `self.shared.workspaces`, updates
    /// `self.device.workspace_paths`, and persists `device.local.json` atomically.
    pub fn rebind_workspace_path(
        &mut self,
        workspace_id: &str,
        local_path: impl Into<String>,
    ) -> ConfigResult<()> {
        if !self.shared.workspaces.iter().any(|ws| ws.id == workspace_id) {
            return Err(ConfigError::UnknownWorkspace(workspace_id.to_string()));
        }

        let trimmed = local_path.into().trim().to_string();
        if trimmed.is_empty() {
            return Err(ConfigError::InvalidWorkspacePath(
                "workspace local path cannot be empty".into(),
            ));
        }

        self.device
            .workspace_paths
            .insert(workspace_id.to_string(), trimmed);
        write_json_atomic(&self.dir.join("device.local.json"), &self.device)?;
        Ok(())
    }

    /// Returns all unresolved logical workspaces (missing binding or pointing to a non-existent
    /// directory on disk) together with auto-detected local candidate directories.
    pub fn unresolved_workspace_infos(&self) -> Vec<UnresolvedWorkspaceInfo> {
        let roots = default_workspace_search_roots();
        self.unresolved_workspace_infos_in_roots(&roots)
    }

    /// Same as [`Self::unresolved_workspace_infos`], searching only the provided root directories.
    pub fn unresolved_workspace_infos_in_roots(
        &self,
        roots: &[PathBuf],
    ) -> Vec<UnresolvedWorkspaceInfo> {
        self.shared
            .workspaces
            .iter()
            .filter(|ws| !self.has_valid_local_binding(&ws.id))
            .map(|ws| UnresolvedWorkspaceInfo {
                id: ws.id.clone(),
                label: ws.label.clone(),
                alias: ws.alias.clone(),
                candidate_paths: detect_candidate_dirs_in_roots(
                    roots,
                    &ws.label,
                    ws.alias.as_deref(),
                ),
            })
            .collect()
    }
}

/// Scans common local project roots case-insensitively for directories matching `label` or `alias`.
pub fn detect_candidate_dirs(label: &str, alias: Option<&str>) -> Vec<PathBuf> {
    let roots = default_workspace_search_roots();
    detect_candidate_dirs_in_roots(&roots, label, alias)
}

/// Scans the specified `roots` case-insensitively for immediate child directories matching
/// `label` or `alias`, returning deduplicated candidate paths ranked by match quality.
pub fn detect_candidate_dirs_in_roots(
    roots: &[PathBuf],
    label: &str,
    alias: Option<&str>,
) -> Vec<PathBuf> {
    let label_lower = label.trim().to_ascii_lowercase();
    let alias_lower = alias
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty());

    if label_lower.is_empty() && alias_lower.is_none() {
        return Vec::new();
    }

    let label_parts: Vec<&str> = label_lower.split_whitespace().collect();
    let label_kebab = label_parts.join("-");
    let label_snake = label_parts.join("_");
    let label_compact = compact_alnum(&label_lower);

    let mut matches: Vec<(u8, PathBuf)> = Vec::new();

    for root in roots {
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };

        for entry in entries.flatten() {
            let candidate = entry.path();
            if !candidate.is_dir() {
                continue;
            }

            let dir_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            let rank = if !label_lower.is_empty()
                && (dir_name == label_lower || dir_name == label_kebab || dir_name == label_snake)
            {
                Some(0)
            } else if alias_lower.as_deref().is_some_and(|a| dir_name == a) {
                Some(1)
            } else if label_compact.len() >= 2 && compact_alnum(&dir_name) == label_compact {
                Some(2)
            } else {
                None
            };

            if let Some(rank) = rank {
                matches.push((rank, candidate));
            }
        }
    }

    matches.sort_by(|(rank_a, path_a), (rank_b, path_b)| {
        rank_a
            .cmp(rank_b)
            .then_with(|| normalize_path_key(path_a).cmp(&normalize_path_key(path_b)))
    });

    dedup_paths(matches.into_iter().map(|(_, path)| path).collect())
}

pub(crate) fn is_valid_local_dir(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    expand_home_prefix(trimmed).is_dir()
}

fn read_and_validate_bundle(path: &Path) -> ConfigResult<ConfigExportBundle> {
    let text = fs::read_to_string(path)?;
    let bundle: ConfigExportBundle = serde_json::from_str(&text)?;
    validate_bundle_schema(&bundle)?;
    Ok(bundle)
}

pub(crate) fn validate_bundle_schema(bundle: &ConfigExportBundle) -> ConfigResult<()> {
    if bundle.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(ConfigError::UnsupportedSchema(bundle.schema_version));
    }
    if bundle.shared.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(ConfigError::UnsupportedSchema(bundle.shared.schema_version));
    }
    if bundle.platform.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(ConfigError::UnsupportedSchema(
            bundle.platform.schema_version,
        ));
    }
    Ok(())
}

fn current_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE")
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))
            .map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

fn expand_home_prefix(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = current_home_dir()
    {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = current_home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

fn default_workspace_search_roots() -> Vec<PathBuf> {
    let mut roots = vec![
        PathBuf::from(r"D:\project"),
        PathBuf::from(r"D:\projects"),
        PathBuf::from(r"C:\project"),
        PathBuf::from(r"C:\projects"),
    ];

    if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(profile);
        roots.push(base.join("projects"));
        roots.push(base.join("code"));
        roots.push(base.join("workspace"));
    }

    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        let base = PathBuf::from(home);
        roots.push(base.join("projects"));
        roots.push(base.join("code"));
        roots.push(base.join("workspace"));
    }

    dedup_paths(roots)
}

fn compact_alnum(input: &str) -> String {
    input
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .collect()
}

fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    let trimmed = raw.trim_end_matches('/');
    if cfg!(windows) {
        trimmed.to_ascii_lowercase()
    } else {
        trimmed.to_string()
    }
}

fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut result = Vec::with_capacity(paths.len());
    for path in paths {
        let key = normalize_path_key(&path);
        if seen.insert(key) {
            result.push(path);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;
    use crate::config::Quicklink;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nookim-sync-io-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn export_to_file_excludes_device_paths_and_creates_parent_dirs() {
        let base = unique_temp_dir("export");
        let win_dir = base.join("win-cfg");
        let bundle_path = base
            .join("nested")
            .join("exports")
            .join("nookim-bundle.json");

        let mut win_cfg = ConfigService::load_or_create(&win_dir, "Windows").unwrap();
        win_cfg.shared.theme = "anodized_silver".into();
        win_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.nookim".into(),
            label: "Nookim".into(),
            alias: Some("nk".into()),
        });
        win_cfg.shared.quicklinks.push(Quicklink {
            id: "ql.docs".into(),
            title: "Docs".into(),
            url_template: "https://docs.rs/{query}".into(),
            keyword: Some("rs".into()),
        });
        win_cfg
            .platform
            .hotkeys
            .insert("launcher.toggle".into(), Some("Alt+Space".into()));
        win_cfg.device.device_name = "PRIVATE-WORKSTATION-99".into();
        win_cfg.device.fallback_launcher_hotkey = Some("Ctrl+Shift+F12".into());
        win_cfg.device.workspace_paths.insert(
            "ws.nookim".into(),
            r"D:\private-local-only\nookim-secret-dir".into(),
        );
        win_cfg.save_all().unwrap();

        let summary = win_cfg.export_bundle_to_file(&bundle_path).unwrap();
        assert_eq!(summary.path, bundle_path);
        assert_eq!(summary.schema_version, CONFIG_SCHEMA_VERSION);
        assert_eq!(summary.os, "windows");
        assert_eq!(summary.workspaces_count, 1);
        assert_eq!(summary.quicklinks_count, win_cfg.shared.quicklinks.len());
        assert_eq!(summary.hotkeys_count, 1);
        assert!(summary.excluded_device_and_secrets);

        let raw_json = fs::read_to_string(&bundle_path).unwrap();
        assert!(!raw_json.contains("private-local-only"));
        assert!(!raw_json.contains("nookim-secret-dir"));
        assert!(!raw_json.contains("workspace_paths"));
        assert!(!raw_json.contains("PRIVATE-WORKSTATION-99"));
        assert!(!raw_json.contains("fallback_launcher_hotkey"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cross_os_preview_and_import_preserves_target_platform_and_detects_missing_workspaces() {
        let base = unique_temp_dir("cross-os");
        let win_dir = base.join("win-cfg");
        let mac_dir = base.join("mac-cfg");
        let bundle_path = base.join("win-export.json");

        let mut win_cfg = ConfigService::load_or_create(&win_dir, "Windows").unwrap();
        win_cfg.shared.theme = "anodized_silver".into();
        win_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.nookim".into(),
            label: "Nookim".into(),
            alias: Some("nk".into()),
        });
        win_cfg.platform.windows_mac_keymap_enabled = true;
        win_cfg
            .platform
            .hotkeys
            .insert("launcher.toggle".into(), Some("Alt+Space".into()));
        win_cfg.save_all().unwrap();
        win_cfg.export_bundle_to_file(&bundle_path).unwrap();

        let mut mac_cfg = ConfigService::load_or_create(&mac_dir, "macOS").unwrap();
        mac_cfg
            .platform
            .hotkeys
            .insert("launcher.toggle".into(), Some("Cmd+Space".into()));
        mac_cfg.save_all().unwrap();

        // Preview must not mutate mac_cfg
        let preview = mac_cfg.preview_bundle_file(&bundle_path).unwrap();
        assert_eq!(preview.schema_version, CONFIG_SCHEMA_VERSION);
        assert_eq!(preview.source_os, "windows");
        assert!(!preview.target_os_matches);
        assert_eq!(preview.theme, "anodized_silver");
        assert_eq!(preview.workspaces_count, 1);
        assert_eq!(preview.hotkeys_count, 1);
        assert_eq!(preview.missing_workspaces.len(), 1);
        assert_eq!(preview.missing_workspaces[0].id, "ws.nookim");
        assert!(mac_cfg.shared.workspaces.is_empty());
        assert_eq!(mac_cfg.shared.theme, "smoked_titanium");

        // Import applies SharedConfig, keeps macOS PlatformConfig, flags missing local binding
        let report = mac_cfg.import_bundle_from_file(&bundle_path).unwrap();
        assert_eq!(report.missing_workspace_bindings, vec!["ws.nookim"]);
        assert_eq!(mac_cfg.shared.theme, "anodized_silver");
        assert_eq!(mac_cfg.shared.workspaces.len(), 1);
        assert_eq!(mac_cfg.platform.os, "macos");
        assert!(!mac_cfg.platform.windows_mac_keymap_enabled);
        assert_eq!(
            mac_cfg
                .platform
                .hotkeys
                .get("launcher.toggle")
                .and_then(|v| v.as_deref()),
            Some("Cmd+Space")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rebind_workspace_resolves_missing_binding_and_persists_to_device_local_json() {
        let base = unique_temp_dir("rebind");
        let cfg_dir = base.join("mac-cfg");
        let bundle_path = base.join("bundle.json");
        let local_repo = base.join("local-nookim");
        fs::create_dir_all(&local_repo).unwrap();

        let mut cfg = ConfigService::load_or_create(&cfg_dir, "macOS").unwrap();
        cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.nookim".into(),
            label: "Nookim".into(),
            alias: Some("nk".into()),
        });
        cfg.save_all().unwrap();
        cfg.export_bundle_to_file(&bundle_path).unwrap();

        assert_eq!(cfg.unresolved_workspaces(), vec!["ws.nookim"]);
        assert!(matches!(
            cfg.rebind_workspace_path("ws.unknown", local_repo.to_string_lossy().as_ref()),
            Err(ConfigError::UnknownWorkspace(_))
        ));
        assert!(matches!(
            cfg.rebind_workspace_path("ws.nookim", "   "),
            Err(ConfigError::InvalidWorkspacePath(_))
        ));

        let repo_str = local_repo.to_string_lossy().to_string();
        cfg.rebind_workspace_path("ws.nookim", &repo_str).unwrap();

        assert!(cfg.unresolved_workspaces().is_empty());
        assert!(cfg.unresolved_workspace_infos().is_empty());

        // Reload from disk to confirm device.local.json persistence
        let reloaded = ConfigService::load_or_create(&cfg_dir, "macOS").unwrap();
        assert_eq!(
            reloaded.device.workspace_paths.get("ws.nookim").map(String::as_str),
            Some(repo_str.as_str())
        );
        assert!(reloaded.unresolved_workspaces().is_empty());

        let preview = reloaded.preview_bundle_file(&bundle_path).unwrap();
        assert!(preview.missing_workspaces.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn candidate_auto_detection_finds_matching_temp_dirs_case_insensitively() {
        let base = unique_temp_dir("candidates");
        let root_a = base.join("projects");
        let root_b = base.join("code");
        let cfg_dir = base.join("cfg");
        fs::create_dir_all(&root_a).unwrap();
        fs::create_dir_all(&root_b).unwrap();

        let exact_dir = root_a.join("NookimStudio");
        let kebab_dir = root_b.join("nookim-studio");
        let alias_dir = root_b.join("NK");
        let unrelated_dir = root_a.join("unrelated-project");
        let matching_file = root_a.join("nookim-studio");
        fs::create_dir_all(&exact_dir).unwrap();
        fs::create_dir_all(&kebab_dir).unwrap();
        fs::create_dir_all(&alias_dir).unwrap();
        fs::create_dir_all(&unrelated_dir).unwrap();
        // Regular file with matching name must be ignored
        fs::write(&matching_file, "not a directory").unwrap();

        let roots = vec![root_a.clone(), root_b.clone()];
        let candidates = detect_candidate_dirs_in_roots(&roots, "Nookim Studio", Some("nk"));
        assert_eq!(candidates.len(), 3);
        // Rank 0 (kebab exact match) comes first, rank 1 (alias exact) second, rank 2 (compact) third
        assert_eq!(candidates[0], kebab_dir);
        assert_eq!(candidates[1], alias_dir);
        assert_eq!(candidates[2], exact_dir);

        // Unresolved workspace pointing to a non-existent folder is detected with candidate paths
        let mut cfg = ConfigService::load_or_create(&cfg_dir, "Windows").unwrap();
        cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.studio".into(),
            label: "Nookim Studio".into(),
            alias: Some("nk".into()),
        });
        cfg.device.workspace_paths.insert(
            "ws.studio".into(),
            base.join("deleted-dir").to_string_lossy().to_string(),
        );
        cfg.save_all().unwrap();

        let infos = cfg.unresolved_workspace_infos_in_roots(&roots);
        assert_eq!(infos.len(), 1);
        assert_eq!(infos[0].id, "ws.studio");
        assert_eq!(infos[0].label, "Nookim Studio");
        assert_eq!(infos[0].alias.as_deref(), Some("nk"));
        assert_eq!(infos[0].candidate_paths, candidates);

        // Verify default_bundle_path ends with the standard bundle filename
        assert_eq!(
            cfg.default_bundle_path()
                .file_name()
                .and_then(|n| n.to_str()),
            Some(DEFAULT_BUNDLE_FILENAME)
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_rejects_unsupported_future_schema_version() {
        let base = unique_temp_dir("schema");
        let cfg_dir = base.join("cfg");
        let bundle_path = base.join("future.json");

        let cfg = ConfigService::load_or_create(&cfg_dir, "Windows").unwrap();
        let mut bundle = cfg.export_bundle();
        bundle.schema_version = CONFIG_SCHEMA_VERSION + 1;
        fs::write(&bundle_path, serde_json::to_string_pretty(&bundle).unwrap()).unwrap();

        assert!(matches!(
            cfg.preview_bundle_file(&bundle_path),
            Err(ConfigError::UnsupportedSchema(v)) if v == CONFIG_SCHEMA_VERSION + 1
        ));

        let _ = fs::remove_dir_all(&base);
    }
}
