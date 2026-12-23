use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use nookim_kernel::{
    CONFIG_SCHEMA_VERSION, ConfigExportBundle, ConfigService, LexiconPreset, LogicalWorkspace,
    PlatformConfig, Quicklink, SharedConfig,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncPayload {
    pub updated_at_ms: u64,
    pub device_id: String,
    pub shared: SharedConfig,
    pub platform: Option<PlatformConfig>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigDiffPreview {
    pub added_workspaces: Vec<String>,
    pub updated_workspaces: Vec<String>,
    pub added_quicklinks: Vec<String>,
    pub updated_quicklinks: Vec<String>,
    pub added_favorites: Vec<String>,
    pub scalar_changes: Vec<String>,
    pub missing_local_workspaces: Vec<String>,
    pub platform_will_apply: bool,
}

fn expand_home_prefix(raw: &str) -> PathBuf {
    let home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME")
    };
    if let Some(home_os) = home.filter(|v| !v.is_empty()) {
        let home_dir = PathBuf::from(home_os);
        if raw == "~" {
            return home_dir;
        }
        if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
            return home_dir.join(rest);
        }
    }
    PathBuf::from(raw)
}

fn has_valid_local_binding(local: &ConfigService, workspace_id: &str) -> bool {
    local
        .device
        .workspace_paths
        .get(workspace_id)
        .is_some_and(|p| {
            let trimmed = p.trim();
            !trimmed.is_empty() && expand_home_prefix(trimmed).is_dir()
        })
}

pub fn validate_bundle_schema(bundle: &ConfigExportBundle) -> Result<(), String> {
    if bundle.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(format!("不支持的配置包版本: {}", bundle.schema_version));
    }
    if bundle.shared.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(format!(
            "不支持的共享配置版本: {}",
            bundle.shared.schema_version
        ));
    }
    if bundle.platform.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(format!(
            "不支持的平台配置版本: {}",
            bundle.platform.schema_version
        ));
    }
    Ok(())
}

pub fn compute_bundle_diff(
    local: &ConfigService,
    incoming: &ConfigExportBundle,
    include_platform: bool,
) -> ConfigDiffPreview {
    let local_ws: HashMap<&str, &LogicalWorkspace> = local
        .shared
        .workspaces
        .iter()
        .map(|ws| (ws.id.as_str(), ws))
        .collect();
    let mut added_workspaces = Vec::new();
    let mut updated_workspaces = Vec::new();
    for ws in &incoming.shared.workspaces {
        match local_ws.get(ws.id.as_str()) {
            None => added_workspaces.push(ws.id.clone()),
            Some(cur) if *cur != ws => updated_workspaces.push(ws.id.clone()),
            Some(_) => {}
        }
    }

    let local_ql: HashMap<&str, &Quicklink> = local
        .shared
        .quicklinks
        .iter()
        .map(|ql| (ql.id.as_str(), ql))
        .collect();
    let mut added_quicklinks = Vec::new();
    let mut updated_quicklinks = Vec::new();
    for ql in &incoming.shared.quicklinks {
        match local_ql.get(ql.id.as_str()) {
            None => added_quicklinks.push(ql.id.clone()),
            Some(cur) if *cur != ql => updated_quicklinks.push(ql.id.clone()),
            Some(_) => {}
        }
    }

    let local_favs: HashSet<&str> = local.shared.favorites.iter().map(String::as_str).collect();
    let mut seen_added_fav = HashSet::new();
    let mut added_favorites = Vec::new();
    for fav in &incoming.shared.favorites {
        if !local_favs.contains(fav.as_str()) && seen_added_fav.insert(fav.as_str()) {
            added_favorites.push(fav.clone());
        }
    }

    let mut scalar_changes = Vec::new();
    let ls = &local.shared;
    let rs = &incoming.shared;
    fn display_or_default(s: &str) -> &str {
        let trimmed = s.trim();
        if trimmed.is_empty() { "默认" } else { trimmed }
    }
    if ls.appearance_mode != rs.appearance_mode {
        scalar_changes.push(format!(
            "外观模式: {} → {}",
            ls.appearance_mode, rs.appearance_mode
        ));
    }
    if ls.dark_theme != rs.dark_theme {
        scalar_changes.push(format!("深色主题: {} → {}", ls.dark_theme, rs.dark_theme));
    }
    if ls.light_theme != rs.light_theme {
        scalar_changes.push(format!("浅色主题: {} → {}", ls.light_theme, rs.light_theme));
    }
    if ls.theme != rs.theme {
        scalar_changes.push(format!("主题: {} → {}", ls.theme, rs.theme));
    }
    if ls.icon_pack != rs.icon_pack {
        scalar_changes.push(format!(
            "图标包: {} → {}",
            ls.icon_pack.as_deref().unwrap_or("默认"),
            rs.icon_pack.as_deref().unwrap_or("默认")
        ));
    }
    if ls.advanced != rs.advanced {
        scalar_changes.push("高级界面参数已变更".into());
    }
    if ls.blur_to_hide != rs.blur_to_hide {
        scalar_changes.push(format!(
            "失焦隐藏: {} → {}",
            ls.blur_to_hide, rs.blur_to_hide
        ));
    }
    if ls.window_gap_px != rs.window_gap_px {
        scalar_changes.push(format!(
            "窗口间距: {}px → {}px",
            ls.window_gap_px, rs.window_gap_px
        ));
    }
    if ls.clipboard_smart_suggest != rs.clipboard_smart_suggest {
        scalar_changes.push(format!(
            "剪贴板智能建议: {} → {}",
            ls.clipboard_smart_suggest, rs.clipboard_smart_suggest
        ));
    }
    if ls.clipboard_excluded_apps != rs.clipboard_excluded_apps {
        scalar_changes.push("剪贴板排除应用列表已变更".into());
    }
    if ls.ai_model_mirror != rs.ai_model_mirror {
        scalar_changes.push(format!(
            "AI 模型镜像: {} → {}",
            ls.ai_model_mirror, rs.ai_model_mirror
        ));
    }
    if ls.ai_translate_tier != rs.ai_translate_tier {
        scalar_changes.push(format!(
            "AI 翻译档位: {} → {}",
            ls.ai_translate_tier, rs.ai_translate_tier
        ));
    }
    if ls.ai_idle_unload_secs != rs.ai_idle_unload_secs {
        scalar_changes.push(format!(
            "AI 空闲卸载: {}s → {}s",
            ls.ai_idle_unload_secs, rs.ai_idle_unload_secs
        ));
    }
    if ls.link_auto_accept_trusted != rs.link_auto_accept_trusted {
        scalar_changes.push(format!(
            "互传信任自动接收: {} → {}",
            ls.link_auto_accept_trusted, rs.link_auto_accept_trusted
        ));
    }
    if ls.link_relay_confirm_mb != rs.link_relay_confirm_mb {
        scalar_changes.push(format!(
            "中继确认阈值: {}MB → {}MB",
            ls.link_relay_confirm_mb, rs.link_relay_confirm_mb
        ));
    }
    if ls.link_allowed_tunnel_ports != rs.link_allowed_tunnel_ports {
        scalar_changes.push("隧道允许端口列表已变更".into());
    }
    if ls.sync_auto_enabled != rs.sync_auto_enabled {
        scalar_changes.push(format!(
            "自动同步: {} → {}",
            ls.sync_auto_enabled, rs.sync_auto_enabled
        ));
    }
    if ls.sync_include_platform_same_os != rs.sync_include_platform_same_os {
        scalar_changes.push(format!(
            "同系统同步平台配置: {} → {}",
            ls.sync_include_platform_same_os, rs.sync_include_platform_same_os
        ));
    }
    if ls.lexicon_familiar_domains != rs.lexicon_familiar_domains {
        scalar_changes.push("术语簿熟区画像已变更".into());
    }
    if ls.lexicon_provider != rs.lexicon_provider {
        scalar_changes.push(format!(
            "术语簿供应商: {} → {}",
            ls.lexicon_provider, rs.lexicon_provider
        ));
    }
    if ls.lexicon_base_url != rs.lexicon_base_url {
        scalar_changes.push(format!(
            "术语簿接口地址: {} → {}",
            display_or_default(&ls.lexicon_base_url),
            display_or_default(&rs.lexicon_base_url)
        ));
    }
    if ls.lexicon_model != rs.lexicon_model {
        scalar_changes.push(format!(
            "术语簿模型: {} → {}",
            display_or_default(&ls.lexicon_model),
            display_or_default(&rs.lexicon_model)
        ));
    }
    if ls.lexicon_provider_models != rs.lexicon_provider_models {
        scalar_changes.push("术语簿各供应商模型配置已变更".into());
    }
    if ls.lexicon_default_preset != rs.lexicon_default_preset {
        scalar_changes.push(format!(
            "术语簿默认范式: {} → {}",
            ls.lexicon_default_preset, rs.lexicon_default_preset
        ));
    }
    if ls.lexicon_presets != rs.lexicon_presets {
        scalar_changes.push("术语簿范式预设列表已变更".into());
    }

    let mut missing_local_workspaces = Vec::new();
    let mut seen_ws = HashSet::new();
    for ws in local
        .shared
        .workspaces
        .iter()
        .chain(incoming.shared.workspaces.iter())
    {
        if seen_ws.insert(ws.id.as_str()) && !has_valid_local_binding(local, &ws.id) {
            missing_local_workspaces.push(ws.id.clone());
        }
    }

    let platform_will_apply =
        include_platform && incoming.platform.os.eq_ignore_ascii_case(&local.platform.os);

    ConfigDiffPreview {
        added_workspaces,
        updated_workspaces,
        added_quicklinks,
        updated_quicklinks,
        added_favorites,
        scalar_changes,
        missing_local_workspaces,
        platform_will_apply,
    }
}

pub fn merge_shared_lww(
    local: &SharedConfig,
    local_ts: u64,
    local_dev: &str,
    remote: &SharedConfig,
    remote_ts: u64,
    remote_dev: &str,
) -> SharedConfig {
    let remote_wins = (remote_ts, remote_dev) > (local_ts, local_dev);

    let remote_ws_map: HashMap<&str, &LogicalWorkspace> = remote
        .workspaces
        .iter()
        .map(|ws| (ws.id.as_str(), ws))
        .collect();
    let mut seen_ws = HashSet::new();
    let mut workspaces = Vec::with_capacity(local.workspaces.len() + remote.workspaces.len());
    for ws in &local.workspaces {
        seen_ws.insert(ws.id.as_str());
        if let Some(rws) = remote_ws_map.get(ws.id.as_str())
            && remote_wins
        {
            workspaces.push((*rws).clone());
        } else {
            workspaces.push(ws.clone());
        }
    }
    for rws in &remote.workspaces {
        if seen_ws.insert(rws.id.as_str()) {
            workspaces.push(rws.clone());
        }
    }

    let remote_ql_map: HashMap<&str, &Quicklink> = remote
        .quicklinks
        .iter()
        .map(|ql| (ql.id.as_str(), ql))
        .collect();
    let mut seen_ql = HashSet::new();
    let mut quicklinks = Vec::with_capacity(local.quicklinks.len() + remote.quicklinks.len());
    for ql in &local.quicklinks {
        seen_ql.insert(ql.id.as_str());
        if let Some(rql) = remote_ql_map.get(ql.id.as_str())
            && remote_wins
        {
            quicklinks.push((*rql).clone());
        } else {
            quicklinks.push(ql.clone());
        }
    }
    for rql in &remote.quicklinks {
        if seen_ql.insert(rql.id.as_str()) {
            quicklinks.push(rql.clone());
        }
    }

    let mut seen_fav = HashSet::new();
    let mut favorites = Vec::with_capacity(local.favorites.len() + remote.favorites.len());
    for fav in local.favorites.iter().chain(remote.favorites.iter()) {
        if seen_fav.insert(fav.as_str()) {
            favorites.push(fav.clone());
        }
    }

    let remote_preset_map: HashMap<&str, &LexiconPreset> = remote
        .lexicon_presets
        .iter()
        .map(|p| (p.id.as_str(), p))
        .collect();
    let mut seen_presets = HashSet::new();
    let mut lexicon_presets =
        Vec::with_capacity(local.lexicon_presets.len() + remote.lexicon_presets.len());
    for p in &local.lexicon_presets {
        seen_presets.insert(p.id.as_str());
        if let Some(rp) = remote_preset_map.get(p.id.as_str())
            && remote_wins
        {
            lexicon_presets.push((*rp).clone());
        } else {
            lexicon_presets.push(p.clone());
        }
    }
    for rp in &remote.lexicon_presets {
        if seen_presets.insert(rp.id.as_str()) {
            lexicon_presets.push(rp.clone());
        }
    }

    let mut lexicon_provider_models = local.lexicon_provider_models.clone();
    for (provider_key, remote_cfg) in &remote.lexicon_provider_models {
        match lexicon_provider_models.get(provider_key) {
            None => {
                lexicon_provider_models.insert(provider_key.clone(), remote_cfg.clone());
            }
            Some(_) if remote_wins => {
                lexicon_provider_models.insert(provider_key.clone(), remote_cfg.clone());
            }
            Some(_) => {}
        }
    }

    let winner = if remote_wins { remote } else { local };

    SharedConfig {
        schema_uri: winner.schema_uri.clone(),
        schema_version: local.schema_version.max(remote.schema_version),
        appearance_mode: winner.appearance_mode.clone(),
        dark_theme: winner.dark_theme.clone(),
        light_theme: winner.light_theme.clone(),
        theme: winner.theme.clone(),
        icon_pack: winner.icon_pack.clone(),
        blur_to_hide: winner.blur_to_hide,
        clipboard_smart_suggest: winner.clipboard_smart_suggest,
        clipboard_excluded_apps: winner.clipboard_excluded_apps.clone(),
        window_gap_px: winner.window_gap_px,
        ai_model_mirror: winner.ai_model_mirror.clone(),
        ai_translate_tier: winner.ai_translate_tier.clone(),
        ai_idle_unload_secs: winner.ai_idle_unload_secs,
        link_auto_accept_trusted: winner.link_auto_accept_trusted,
        link_relay_confirm_mb: winner.link_relay_confirm_mb,
        link_allowed_tunnel_ports: winner.link_allowed_tunnel_ports.clone(),
        sync_auto_enabled: winner.sync_auto_enabled,
        sync_include_platform_same_os: winner.sync_include_platform_same_os,
        lexicon_familiar_domains: winner.lexicon_familiar_domains.clone(),
        lexicon_provider: winner.lexicon_provider.clone(),
        lexicon_base_url: winner.lexicon_base_url.clone(),
        lexicon_model: winner.lexicon_model.clone(),
        lexicon_provider_models,
        lexicon_default_preset: winner.lexicon_default_preset.clone(),
        lexicon_presets,
        advanced: winner.advanced.clone(),
        workspaces,
        quicklinks,
        favorites,
    }
}

pub fn merge_bundle_with_local_meta(
    local: &mut ConfigService,
    local_ts: u64,
    local_dev: &str,
    incoming: &ConfigExportBundle,
    apply_platform: bool,
    remote_ts: u64,
    remote_dev: &str,
) -> Result<ConfigDiffPreview, String> {
    validate_bundle_schema(incoming)?;
    let diff = compute_bundle_diff(local, incoming, apply_platform);
    let merged_shared = merge_shared_lww(
        &local.shared,
        local_ts,
        local_dev,
        &incoming.shared,
        remote_ts,
        remote_dev,
    );
    local.shared = merged_shared;
    if diff.platform_will_apply {
        local.platform = incoming.platform.clone();
    }
    local
        .save_all()
        .map_err(|e| format!("保存合并后配置失败: {e}"))?;
    Ok(diff)
}

pub fn merge_bundle(
    local: &mut ConfigService,
    incoming: &ConfigExportBundle,
    apply_platform: bool,
    remote_ts: u64,
    remote_dev: &str,
) -> Result<ConfigDiffPreview, String> {
    let local_dev = local.device.device_name.clone();
    merge_bundle_with_local_meta(
        local,
        0,
        &local_dev,
        incoming,
        apply_platform,
        remote_ts,
        remote_dev,
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    static MERGE_TEST_SEQ: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let seq = MERGE_TEST_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nookim-merge-{label}-{}-{seq}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn diff_and_lww_cover_appearance_advanced_and_lexicon_provider_fields() {
        let base = temp_dir("lexicon-diff");
        let local_dir = base.join("local");
        let remote_dir = base.join("remote");

        let local_cfg = ConfigService::load_or_create(&local_dir, "macos").unwrap();
        let mut remote_cfg = ConfigService::load_or_create(&remote_dir, "macos").unwrap();
        remote_cfg.shared.appearance_mode = "light".into();
        remote_cfg.shared.dark_theme = "midnight_ink".into();
        remote_cfg.shared.light_theme = "warm_paper".into();
        remote_cfg.shared.icon_pack = Some("mono_outline".into());
        remote_cfg.shared.advanced.window_width_px = 760;
        remote_cfg.shared.lexicon_provider = "deepseek".into();
        remote_cfg.shared.lexicon_base_url = "https://proxy.example.com/v1".into();
        remote_cfg.shared.lexicon_model = "deepseek-reasoner".into();
        remote_cfg.shared.lexicon_default_preset = "preset.ui".into();

        let bundle = remote_cfg.export_bundle();
        let diff = compute_bundle_diff(&local_cfg, &bundle, false);
        let joined = diff.scalar_changes.join("\n");
        assert!(joined.contains("外观模式: system → light"));
        assert!(joined.contains("深色主题: smoked_titanium → midnight_ink"));
        assert!(joined.contains("浅色主题: anodized_silver → warm_paper"));
        assert!(joined.contains("图标包: 默认 → mono_outline"));
        assert!(joined.contains("高级界面参数已变更"));
        assert!(joined.contains("术语簿供应商: gemini → deepseek"));
        assert!(joined.contains("术语簿接口地址: 默认 → https://proxy.example.com/v1"));
        assert!(joined.contains("术语簿模型: 默认 → deepseek-reasoner"));
        assert!(joined.contains("术语簿默认范式: preset.business → preset.ui"));

        let merged_remote_wins = merge_shared_lww(
            &local_cfg.shared,
            10,
            "dev-a",
            &remote_cfg.shared,
            20,
            "dev-b",
        );
        assert_eq!(merged_remote_wins.appearance_mode, "light");
        assert_eq!(merged_remote_wins.dark_theme, "midnight_ink");
        assert_eq!(merged_remote_wins.light_theme, "warm_paper");
        assert_eq!(
            merged_remote_wins.icon_pack.as_deref(),
            Some("mono_outline")
        );
        assert_eq!(merged_remote_wins.advanced.window_width_px, 760);
        assert_eq!(merged_remote_wins.lexicon_provider, "deepseek");
        assert_eq!(
            merged_remote_wins.lexicon_base_url,
            "https://proxy.example.com/v1"
        );
        assert_eq!(merged_remote_wins.lexicon_model, "deepseek-reasoner");
        assert_eq!(merged_remote_wins.lexicon_default_preset, "preset.ui");

        let merged_local_wins = merge_shared_lww(
            &local_cfg.shared,
            30,
            "dev-a",
            &remote_cfg.shared,
            20,
            "dev-b",
        );
        assert_eq!(merged_local_wins.lexicon_provider, "gemini");
        assert_eq!(merged_local_wins.lexicon_base_url, "");
        assert_eq!(merged_local_wins.lexicon_model, "");
        assert_eq!(merged_local_wins.lexicon_default_preset, "preset.business");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn diff_and_lww_merge_lexicon_provider_models_per_provider() {
        use nookim_kernel::LexiconProviderModelsConfig;

        let base = temp_dir("lexicon-provider-models");
        let local_dir = base.join("local");
        let remote_dir = base.join("remote");

        let mut local_cfg = ConfigService::load_or_create(&local_dir, "macos").unwrap();
        let mut remote_cfg = ConfigService::load_or_create(&remote_dir, "macos").unwrap();

        local_cfg.shared.lexicon_provider_models.insert(
            "gemini".into(),
            LexiconProviderModelsConfig {
                default_model: "gemini-4-hydrogen".into(),
                enabled_models: vec!["gemini-4-hydrogen".into()],
                catalog_models: vec!["gemini-4-hydrogen".into(), "gemini-4-neon".into()],
            },
        );
        local_cfg.shared.lexicon_provider_models.insert(
            "deepseek".into(),
            LexiconProviderModelsConfig {
                default_model: "deepseek-chat".into(),
                enabled_models: vec!["deepseek-chat".into()],
                catalog_models: vec!["deepseek-chat".into(), "deepseek-reasoner".into()],
            },
        );

        remote_cfg.shared.lexicon_provider_models.insert(
            "gemini".into(),
            LexiconProviderModelsConfig {
                default_model: "gemini-4-argon".into(),
                enabled_models: vec!["gemini-4-argon".into(), "gemini-3.8-flash".into()],
                catalog_models: vec!["gemini-4-argon".into(), "gemini-3.8-flash".into()],
            },
        );
        remote_cfg.shared.lexicon_provider_models.insert(
            "custom".into(),
            LexiconProviderModelsConfig {
                default_model: "qwen-max".into(),
                enabled_models: vec!["qwen-max".into()],
                catalog_models: vec!["qwen-max".into()],
            },
        );

        let bundle = remote_cfg.export_bundle();
        let diff = compute_bundle_diff(&local_cfg, &bundle, false);
        assert!(
            diff.scalar_changes
                .iter()
                .any(|c| c.contains("术语簿各供应商模型配置已变更"))
        );

        let merged_remote_wins = merge_shared_lww(
            &local_cfg.shared,
            10,
            "dev-a",
            &remote_cfg.shared,
            20,
            "dev-b",
        );
        assert_eq!(
            merged_remote_wins
                .lexicon_provider_models
                .get("gemini")
                .unwrap()
                .default_model,
            "gemini-4-argon"
        );
        assert_eq!(
            merged_remote_wins
                .lexicon_provider_models
                .get("deepseek")
                .unwrap()
                .default_model,
            "deepseek-chat"
        );
        assert_eq!(
            merged_remote_wins
                .lexicon_provider_models
                .get("custom")
                .unwrap()
                .default_model,
            "qwen-max"
        );

        let merged_local_wins = merge_shared_lww(
            &local_cfg.shared,
            30,
            "dev-a",
            &remote_cfg.shared,
            20,
            "dev-b",
        );
        assert_eq!(
            merged_local_wins
                .lexicon_provider_models
                .get("gemini")
                .unwrap()
                .default_model,
            "gemini-4-hydrogen"
        );
        assert_eq!(
            merged_local_wins
                .lexicon_provider_models
                .get("deepseek")
                .unwrap()
                .default_model,
            "deepseek-chat"
        );
        assert_eq!(
            merged_local_wins
                .lexicon_provider_models
                .get("custom")
                .unwrap()
                .default_model,
            "qwen-max"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
