use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use nookim_kernel::{CONFIG_SCHEMA_VERSION, PlatformConfig, SharedConfig};
use serde::{Deserialize, Serialize};

use crate::chain::now_ms;

pub const MAX_SNAPSHOTS: usize = 5;
const SNAPSHOTS_DIR_NAME: &str = "snapshots";

static SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConfigSnapshotInfo {
    pub id: String,
    pub created_at_ms: u64,
    pub reason: String,
    pub path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SnapshotFile {
    id: String,
    created_at_ms: u64,
    reason: String,
    os_key: String,
    shared: SharedConfig,
    platform: Option<PlatformConfig>,
}

pub(crate) fn write_json_atomic<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("创建目录失败: {e}"))?;
    }
    let payload = serde_json::to_string_pretty(value).map_err(|e| format!("JSON 序列化失败: {e}"))?;
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("data"));
    name.push(format!(".tmp-{}-{seq}", std::process::id()));
    let tmp = path.with_file_name(name);
    fs::write(&tmp, payload).map_err(|e| format!("写入临时文件失败: {e}"))?;
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("原子替换文件失败: {e}")
    })
}

fn snapshots_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(SNAPSHOTS_DIR_NAME)
}

fn read_json_optional<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, String> {
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(path).map_err(|e| format!("读取配置文件失败: {e}"))?;
    serde_json::from_str(&text)
        .map(Some)
        .map_err(|e| format!("解析配置文件失败: {e}"))
}

pub fn create_snapshot(
    config_dir: &Path,
    os_key: &str,
    reason: &str,
) -> Result<ConfigSnapshotInfo, String> {
    let os_norm = os_key.trim().to_ascii_lowercase();
    let shared: SharedConfig = read_json_optional(&config_dir.join("shared.json"))?
        .unwrap_or_default();
    let platform: Option<PlatformConfig> =
        read_json_optional(&config_dir.join(format!("platform-{os_norm}.json")))?;

    let created_at_ms = now_ms();
    let seq = SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let id = format!("{created_at_ms:016}-{seq:04}");
    let dir = snapshots_dir(config_dir);
    fs::create_dir_all(&dir).map_err(|e| format!("创建快照目录失败: {e}"))?;
    let path = dir.join(format!("{id}.json"));

    let record = SnapshotFile {
        id: id.clone(),
        created_at_ms,
        reason: reason.trim().to_string(),
        os_key: os_norm,
        shared,
        platform,
    };
    write_json_atomic(&path, &record)?;

    let existing = list_snapshots(config_dir);
    for stale in existing.into_iter().skip(MAX_SNAPSHOTS) {
        let _ = fs::remove_file(stale.path);
    }

    Ok(ConfigSnapshotInfo {
        id,
        created_at_ms,
        reason: record.reason,
        path,
    })
}

pub fn list_snapshots(config_dir: &Path) -> Vec<ConfigSnapshotInfo> {
    let dir = snapshots_dir(config_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut items = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(record) = serde_json::from_str::<SnapshotFile>(&text) else {
            continue;
        };
        items.push(ConfigSnapshotInfo {
            id: record.id,
            created_at_ms: record.created_at_ms,
            reason: record.reason,
            path,
        });
    }
    items.sort_by(|a, b| {
        b.created_at_ms
            .cmp(&a.created_at_ms)
            .then_with(|| b.id.cmp(&a.id))
    });
    items
}

pub fn rollback_snapshot(
    config_dir: &Path,
    os_key: &str,
    snapshot_id: &str,
) -> Result<(), String> {
    if snapshot_id.is_empty()
        || snapshot_id.contains('/')
        || snapshot_id.contains('\\')
        || snapshot_id.contains("..")
    {
        return Err("无效的快照 ID".into());
    }
    let path = snapshots_dir(config_dir).join(format!("{snapshot_id}.json"));
    if !path.is_file() {
        return Err(format!("未找到指定快照: {snapshot_id}"));
    }
    let text = fs::read_to_string(&path).map_err(|e| format!("读取快照失败: {e}"))?;
    let record: SnapshotFile =
        serde_json::from_str(&text).map_err(|e| format!("解析快照失败: {e}"))?;
    if record.shared.schema_version > CONFIG_SCHEMA_VERSION {
        return Err(format!(
            "不支持的快照配置版本: {}",
            record.shared.schema_version
        ));
    }

    write_json_atomic(&config_dir.join("shared.json"), &record.shared)?;
    let os_norm = os_key.trim().to_ascii_lowercase();
    if let Some(platform) = record.platform
        && platform.os.eq_ignore_ascii_case(&os_norm)
        && platform.schema_version <= CONFIG_SCHEMA_VERSION
    {
        write_json_atomic(
            &config_dir.join(format!("platform-{os_norm}.json")),
            &platform,
        )?;
    }
    Ok(())
}
