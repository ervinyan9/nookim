use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use nookim_kernel::{
    CONFIG_SCHEMA_VERSION, ConfigExportBundle, ConfigService, LogicalWorkspace, PlatformConfig,
    Quicklink, SharedConfig,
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
    if ls.theme != rs.theme {
        scalar_changes.push(format!("主题: {} → {}", ls.theme, rs.theme));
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

    let winner = if remote_wins { remote } else { local };

    SharedConfig {
        schema_version: local.schema_version.max(remote.schema_version),
        theme: winner.theme.clone(),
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
