use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use nookim_kernel::{
    ConfigExportBundle, ConfigService, ScopedStorage, fuzzy_match_score,
};
use nookim_sdk::{
    Action, ActionOutcome, ListRow, MasterDetailData, McpExposurePolicy, ModuleContext,
    ModuleError, ModuleManifest, ModuleResult, NookimModule, Payload, PreviewContent,
    QueryContext, QueryHit, RowSignal, SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};

pub mod chain;
pub mod crypto;
pub mod mailbox;
pub mod merge;
pub mod snapshots;

pub use chain::{
    JOIN_PHRASE_PREFIX, SyncChainMeta, SyncMember, create_chain, decode_join_phrase,
    delete_chain_key, encode_join_phrase, load_chain_key, rotate_on_remove_member, save_chain_key,
};
pub use crypto::{ENVELOPE_VERSION, SyncEnvelope, decrypt_envelope, encrypt_envelope};
pub use mailbox::{
    MAILBOX_TIMEOUT_SECS, pull_http_mailbox, push_http_mailbox, read_local_mailbox,
    write_local_mailbox,
};
pub use merge::{
    ConfigDiffPreview, SyncPayload, compute_bundle_diff, merge_bundle,
    merge_bundle_with_local_meta, merge_shared_lww,
};
pub use snapshots::{
    ConfigSnapshotInfo, MAX_SNAPSHOTS, create_snapshot, list_snapshots, rollback_snapshot,
};

pub const MODULE_ID: &str = "builtin.config_sync";
pub const MODULE_NAME: &str = "多设备配置同步";

const KV_CHAIN_META: &str = "chain_meta";
const KV_DEVICE_ID: &str = "device_id";
const KV_LOCAL_TS: &str = "local_ts";
const KV_LAST_SYNCED_MS: &str = "last_synced_ms";

struct SyncInner {
    meta: Option<SyncChainMeta>,
    device_id: String,
    local_ts: u64,
    last_synced_ms: Option<u64>,
    memory_key: Option<[u8; 32]>,
    use_memory_key_store: bool,
}

#[derive(Clone)]
pub struct ConfigSyncHandle {
    config_dir: PathBuf,
    os_key: String,
    storage: Arc<ScopedStorage>,
    inner: Arc<Mutex<SyncInner>>,
}

impl ConfigSyncHandle {
    pub fn new(
        config_dir: impl Into<PathBuf>,
        os_key: impl Into<String>,
        storage: Arc<ScopedStorage>,
    ) -> Self {
        Self::build(config_dir.into(), os_key.into(), storage, false)
    }

    pub fn new_with_memory_key_store(
        config_dir: impl Into<PathBuf>,
        os_key: impl Into<String>,
        storage: Arc<ScopedStorage>,
    ) -> Self {
        Self::build(config_dir.into(), os_key.into(), storage, true)
    }

    fn build(
        config_dir: PathBuf,
        os_key: String,
        storage: Arc<ScopedStorage>,
        use_memory_key_store: bool,
    ) -> Self {
        let meta = storage
            .get_kv(MODULE_ID, KV_CHAIN_META)
            .ok()
            .flatten()
            .and_then(|s| serde_json::from_str::<SyncChainMeta>(&s).ok());
        let device_id = storage
            .get_kv(MODULE_ID, KV_DEVICE_ID)
            .ok()
            .flatten()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                let id = chain::generate_device_id();
                let _ = storage.put_kv(MODULE_ID, KV_DEVICE_ID, &id);
                id
            });
        let local_ts = storage
            .get_kv(MODULE_ID, KV_LOCAL_TS)
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        let last_synced_ms = storage
            .get_kv(MODULE_ID, KV_LAST_SYNCED_MS)
            .ok()
            .flatten()
            .and_then(|s| s.parse::<u64>().ok());

        Self {
            config_dir,
            os_key: os_key.trim().to_ascii_lowercase(),
            storage,
            inner: Arc::new(Mutex::new(SyncInner {
                meta,
                device_id,
                local_ts,
                last_synced_ms,
                memory_key: None,
                use_memory_key_store,
            })),
        }
    }

    pub fn set_in_memory_key(&self, key: Option<[u8; 32]>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.use_memory_key_store = true;
            guard.memory_key = key;
        }
    }

    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }

    pub fn os_key(&self) -> &str {
        &self.os_key
    }

    fn persist_meta(&self, meta: &SyncChainMeta) -> Result<(), String> {
        let json = serde_json::to_string(meta).map_err(|e| format!("序列化同步链信息失败: {e}"))?;
        self.storage
            .put_kv(MODULE_ID, KV_CHAIN_META, &json)
            .map_err(|e| format!("保存同步链信息失败: {e}"))
    }

    fn clear_persisted_meta(&self) -> Result<(), String> {
        self.storage
            .put_kv(MODULE_ID, KV_CHAIN_META, "")
            .map_err(|e| format!("清除同步链信息失败: {e}"))
    }

    fn store_key(&self, chain_id: &str, key: &[u8; 32]) -> Result<(), String> {
        let use_mem = self
            .inner
            .lock()
            .map_err(|_| "同步状态锁已损坏".to_string())?
            .use_memory_key_store;
        if use_mem {
            let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
            guard.memory_key = Some(*key);
            Ok(())
        } else {
            chain::save_chain_key(chain_id, key)
        }
    }

    fn fetch_key(&self, chain_id: &str) -> Result<[u8; 32], String> {
        let (use_mem, mem_key) = {
            let guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
            (guard.use_memory_key_store, guard.memory_key)
        };
        if use_mem {
            mem_key.ok_or_else(|| "当前未加载同步链密钥".to_string())
        } else {
            chain::load_chain_key(chain_id)?.ok_or_else(|| "系统密钥库中未找到同步链密钥".into())
        }
    }

    fn remove_key(&self, chain_id: &str) -> Result<(), String> {
        let use_mem = self
            .inner
            .lock()
            .map_err(|_| "同步状态锁已损坏".to_string())?
            .use_memory_key_store;
        if use_mem {
            let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
            guard.memory_key = None;
            Ok(())
        } else {
            chain::delete_chain_key(chain_id)
        }
    }

    pub fn create_new_chain(&self, device_name: &str) -> Result<SyncChainMeta, String> {
        let (mut meta, key) = chain::create_chain(device_name, &self.os_key);
        let device_id = self
            .inner
            .lock()
            .map_err(|_| "同步状态锁已损坏".to_string())?
            .device_id
            .clone();
        if let Some(first) = meta.members.first_mut() {
            first.device_id = device_id;
        }
        self.store_key(&meta.chain_id, &key)?;
        self.persist_meta(&meta)?;
        let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
        guard.meta = Some(meta.clone());
        Ok(meta)
    }

    pub fn join_with_phrase(
        &self,
        phrase: &str,
        device_name: &str,
    ) -> Result<SyncChainMeta, String> {
        let (chain_id, epoch, key) = chain::decode_join_phrase(phrase)?;
        let device_id = self
            .inner
            .lock()
            .map_err(|_| "同步状态锁已损坏".to_string())?
            .device_id
            .clone();
        let meta = SyncChainMeta {
            chain_id: chain_id.clone(),
            epoch,
            members: vec![SyncMember {
                device_id,
                device_name: device_name.trim().to_string(),
                os: self.os_key.clone(),
                joined_at_ms: chain::now_ms(),
            }],
        };
        self.store_key(&chain_id, &key)?;
        self.persist_meta(&meta)?;
        let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
        guard.meta = Some(meta.clone());
        Ok(meta)
    }

    pub fn current_chain_meta(&self) -> Option<SyncChainMeta> {
        self.inner.lock().ok()?.meta.clone()
    }

    pub fn export_join_phrase(&self) -> Result<String, String> {
        let meta = self
            .current_chain_meta()
            .ok_or_else(|| "尚未创建或加入同步链".to_string())?;
        let key = self.fetch_key(&meta.chain_id)?;
        Ok(chain::encode_join_phrase(&meta.chain_id, meta.epoch, &key))
    }

    pub fn remove_member(&self, device_id: &str) -> Result<SyncChainMeta, String> {
        let mut meta = self
            .current_chain_meta()
            .ok_or_else(|| "尚未创建或加入同步链".to_string())?;
        let new_key = chain::rotate_on_remove_member(&mut meta, device_id)
            .ok_or_else(|| format!("同步链中未找到成员: {device_id}"))?;
        self.store_key(&meta.chain_id, &new_key)?;
        self.persist_meta(&meta)?;
        let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
        guard.meta = Some(meta.clone());
        Ok(meta)
    }

    pub fn leave_chain(&self) -> Result<(), String> {
        let existing = {
            let mut guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
            guard.meta.take()
        };
        if let Some(meta) = existing {
            self.remove_key(&meta.chain_id)?;
        }
        self.clear_persisted_meta()?;
        Ok(())
    }

    fn load_config(&self) -> Result<ConfigService, String> {
        ConfigService::load_or_create(&self.config_dir, &self.os_key)
            .map_err(|e| format!("加载配置失败: {e}"))
    }

    fn persist_synced_config(
        &self,
        shared: &nookim_kernel::SharedConfig,
        platform: Option<&nookim_kernel::PlatformConfig>,
    ) -> Result<(), String> {
        snapshots::write_json_atomic(&self.config_dir.join("shared.json"), shared)?;
        if let Some(plat) = platform
            && plat.os.eq_ignore_ascii_case(&self.os_key)
        {
            snapshots::write_json_atomic(
                &self
                    .config_dir
                    .join(format!("platform-{}.json", self.os_key)),
                plat,
            )?;
        }
        Ok(())
    }

    pub fn push_to_mailbox(&self) -> Result<(), String> {
        let meta = self
            .current_chain_meta()
            .ok_or_else(|| "尚未创建或加入同步链".to_string())?;
        let key = self.fetch_key(&meta.chain_id)?;
        let cfg = self.load_config()?;
        let device_id = self
            .inner
            .lock()
            .map_err(|_| "同步状态锁已损坏".to_string())?
            .device_id
            .clone();

        let mailbox_dir = cfg
            .device
            .sync_mailbox_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mailbox_url = cfg
            .device
            .sync_mailbox_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if mailbox_dir.is_none() && mailbox_url.is_none() {
            return Err("未配置本地同步信箱目录或远端信箱 URL".into());
        }

        let updated_at_ms = chain::now_ms();
        let payload = SyncPayload {
            updated_at_ms,
            device_id,
            shared: cfg.shared.clone(),
            platform: cfg
                .shared
                .sync_include_platform_same_os
                .then(|| cfg.platform.clone()),
        };
        let plaintext =
            serde_json::to_vec(&payload).map_err(|e| format!("序列化同步载荷失败: {e}"))?;
        let env = crypto::encrypt_envelope(&key, &meta.chain_id, meta.epoch, &plaintext)?;

        if let Some(dir) = mailbox_dir {
            mailbox::write_local_mailbox(Path::new(dir), &meta.chain_id, &env)?;
        }
        if let Some(url) = mailbox_url {
            mailbox::push_http_mailbox(url, &meta.chain_id, &env)?;
        }

        let _ = self
            .storage
            .put_kv(MODULE_ID, KV_LOCAL_TS, &updated_at_ms.to_string());
        let _ = self
            .storage
            .put_kv(MODULE_ID, KV_LAST_SYNCED_MS, &updated_at_ms.to_string());
        if let Ok(mut guard) = self.inner.lock() {
            guard.local_ts = updated_at_ms;
            guard.last_synced_ms = Some(updated_at_ms);
        }
        Ok(())
    }

    pub fn pull_and_merge_from_mailbox(&self) -> Result<Option<ConfigDiffPreview>, String> {
        let meta = self
            .current_chain_meta()
            .ok_or_else(|| "尚未创建或加入同步链".to_string())?;
        let key = self.fetch_key(&meta.chain_id)?;
        let cfg = self.load_config()?;

        let mailbox_dir = cfg
            .device
            .sync_mailbox_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mailbox_url = cfg
            .device
            .sync_mailbox_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if mailbox_dir.is_none() && mailbox_url.is_none() {
            return Err("未配置本地同步信箱目录或远端信箱 URL".into());
        }

        let env = if let Some(dir) = mailbox_dir {
            mailbox::read_local_mailbox(Path::new(dir), &meta.chain_id)?
        } else if let Some(url) = mailbox_url {
            mailbox::pull_http_mailbox(url, &meta.chain_id)?
        } else {
            None
        };
        let Some(env) = env else {
            return Ok(None);
        };

        if env.chain_id != meta.chain_id {
            return Err("同步信封 chain_id 与当前同步链不匹配".into());
        }
        if env.epoch < meta.epoch {
            return Err("同步信封版本已过期（epoch 低于当前密钥轮次）".into());
        }

        let plaintext = crypto::decrypt_envelope(&key, &env)?;
        let payload: SyncPayload =
            serde_json::from_slice(&plaintext).map_err(|e| format!("解析同步载荷失败: {e}"))?;

        let include_platform =
            cfg.shared.sync_include_platform_same_os && payload.platform.is_some();
        let incoming = ConfigExportBundle {
            schema_version: nookim_kernel::CONFIG_SCHEMA_VERSION,
            shared: payload.shared.clone(),
            platform: payload
                .platform
                .clone()
                .unwrap_or_else(|| cfg.platform.clone()),
        };
        merge::validate_bundle_schema(&incoming)?;

        let (local_ts, local_dev) = {
            let guard = self.inner.lock().map_err(|_| "同步状态锁已损坏".to_string())?;
            (guard.local_ts, guard.device_id.clone())
        };
        let diff = merge::compute_bundle_diff(&cfg, &incoming, include_platform);
        let merged_shared = merge::merge_shared_lww(
            &cfg.shared,
            local_ts,
            &local_dev,
            &incoming.shared,
            payload.updated_at_ms,
            &payload.device_id,
        );

        snapshots::create_snapshot(&self.config_dir, &self.os_key, "同步合并前")?;
        self.persist_synced_config(
            &merged_shared,
            diff.platform_will_apply.then_some(&incoming.platform),
        )?;

        let synced_at = chain::now_ms();
        let new_local_ts = local_ts.max(payload.updated_at_ms);
        let _ = self
            .storage
            .put_kv(MODULE_ID, KV_LOCAL_TS, &new_local_ts.to_string());
        let _ = self
            .storage
            .put_kv(MODULE_ID, KV_LAST_SYNCED_MS, &synced_at.to_string());
        if let Ok(mut guard) = self.inner.lock() {
            guard.local_ts = new_local_ts;
            guard.last_synced_ms = Some(synced_at);
        }
        Ok(Some(diff))
    }

    pub fn preview_bundle_file(&self, path: &Path) -> Result<ConfigDiffPreview, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("读取配置包失败: {e}"))?;
        let bundle: ConfigExportBundle =
            serde_json::from_str(&text).map_err(|e| format!("解析配置包失败: {e}"))?;
        merge::validate_bundle_schema(&bundle)?;
        let cfg = self.load_config()?;
        let include_platform = cfg.shared.sync_include_platform_same_os;
        Ok(merge::compute_bundle_diff(&cfg, &bundle, include_platform))
    }

    pub fn merge_bundle_file(
        &self,
        path: &Path,
        apply_platform: bool,
    ) -> Result<ConfigDiffPreview, String> {
        let text = fs::read_to_string(path).map_err(|e| format!("读取配置包失败: {e}"))?;
        let bundle: ConfigExportBundle =
            serde_json::from_str(&text).map_err(|e| format!("解析配置包失败: {e}"))?;
        merge::validate_bundle_schema(&bundle)?;
        let cfg = self.load_config()?;
        let diff = merge::compute_bundle_diff(&cfg, &bundle, apply_platform);
        let now = chain::now_ms();
        let merged_shared = merge::merge_shared_lww(
            &cfg.shared,
            0,
            &cfg.device.device_name,
            &bundle.shared,
            now,
            "bundle-import",
        );
        snapshots::create_snapshot(&self.config_dir, &self.os_key, "导入配置包前")?;
        self.persist_synced_config(
            &merged_shared,
            diff.platform_will_apply.then_some(&bundle.platform),
        )?;
        let _ = self
            .storage
            .put_kv(MODULE_ID, KV_LOCAL_TS, &now.to_string());
        if let Ok(mut guard) = self.inner.lock() {
            guard.local_ts = now;
        }
        Ok(diff)
    }

    pub fn list_snapshots(&self) -> Vec<ConfigSnapshotInfo> {
        snapshots::list_snapshots(&self.config_dir)
    }

    pub fn rollback_snapshot(&self, snapshot_id: &str) -> Result<(), String> {
        snapshots::rollback_snapshot(&self.config_dir, &self.os_key, snapshot_id)
    }

    pub fn rollback_latest(&self) -> Result<ConfigSnapshotInfo, String> {
        let latest = self
            .list_snapshots()
            .into_iter()
            .next()
            .ok_or_else(|| "暂无可回滚的配置快照".to_string())?;
        snapshots::rollback_snapshot(&self.config_dir, &self.os_key, &latest.id)?;
        Ok(latest)
    }
}

pub struct ConfigSyncModule {
    manifest: ModuleManifest,
    handle: ConfigSyncHandle,
}

impl ConfigSyncModule {
    pub fn new(handle: ConfigSyncHandle) -> Self {
        Self {
            manifest: ModuleManifest {
                id: MODULE_ID,
                name: MODULE_NAME,
                icon: "sync",
                triggers: &["sync", "同步"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle,
        }
    }

    pub fn handle(&self) -> &ConfigSyncHandle {
        &self.handle
    }

    fn build_surface(&self) -> UiSurfaceHandle {
        let meta = self.handle.current_chain_meta();
        let snaps = self.handle.list_snapshots();
        let mut rows = Vec::new();
        let mut kv = Vec::new();

        if let Some(m) = &meta {
            kv.push(("同步链 ID".into(), m.chain_id.clone()));
            kv.push(("当前密钥轮次".into(), m.epoch.to_string()));
            kv.push(("成员设备数".into(), m.members.len().to_string()));
            for member in &m.members {
                rows.push(ListRow {
                    id: format!("member:{}", member.device_id),
                    icon: "device".into(),
                    title: member.device_name.clone(),
                    meta: Some(member.os.clone()),
                    shortcut: None,
                    signal: RowSignal::Ok,
                });
            }
        } else {
            kv.push(("同步状态".into(), "尚未创建或加入同步链".into()));
            rows.push(ListRow {
                id: "sync.unconfigured".into(),
                icon: "sync".into(),
                title: "未加入同步链".into(),
                meta: Some("在设置中创建或输入加入口令".into()),
                shortcut: None,
                signal: RowSignal::Warn,
            });
        }
        kv.push(("可用快照数".into(), snaps.len().to_string()));
        for snap in snaps {
            rows.push(ListRow {
                id: format!("snap:{}", snap.id),
                icon: "history".into(),
                title: snap.reason,
                meta: Some(snap.id),
                shortcut: None,
                signal: RowSignal::None,
            });
        }

        UiSurfaceHandle::new(
            MODULE_ID,
            "sync_overview",
            UiSurfaceSpec::MasterDetail(MasterDetailData {
                rows,
                selected_index: 0,
                preview: Some(PreviewContent::KeyValue(kv)),
            }),
        )
    }
}

impl NookimModule for ConfigSyncModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim();
        if q.is_empty() {
            return Vec::new();
        }
        let q_lower = q.to_ascii_lowercase();
        let trigger_match = q_lower == "sync"
            || q_lower.starts_with("sync ")
            || q == "同步"
            || q.starts_with("同步 ");
        let base_score = if trigger_match {
            Some(140)
        } else {
            fuzzy_match_score(q, MODULE_NAME)
                .or_else(|| fuzzy_match_score(q, "sync"))
                .or_else(|| fuzzy_match_score(q, "配置同步"))
        };
        let Some(score) = base_score else {
            return Vec::new();
        };

        let meta = self.handle.current_chain_meta();
        let status_meta = match &meta {
            Some(m) => format!("{} 台设备 · Epoch {}", m.members.len(), m.epoch),
            None => "未加入同步链".into(),
        };
        let signal = if meta.is_some() {
            RowSignal::Ok
        } else {
            RowSignal::Warn
        };
        let snap_count = self.handle.list_snapshots().len();

        vec![
            QueryHit {
                module_id: MODULE_ID.into(),
                id: "config_sync.open".into(),
                icon: "sync".into(),
                icon_image: None,
                title: "多设备配置同步".into(),
                meta: Some(status_meta),
                inline_answer: None,
                score,
                signal,
                primary_action: Action {
                    id: "sync.open_settings".into(),
                    label: "打开同步设置".into(),
                    icon: "settings".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: vec![
                    Action {
                        id: "sync.now".into(),
                        label: "立即同步".into(),
                        icon: "sync".into(),
                        shortcut: None,
                        requires_confirmation: false,
                    },
                    Action {
                        id: "sync.rollback_latest".into(),
                        label: "回滚最近快照".into(),
                        icon: "history".into(),
                        shortcut: None,
                        requires_confirmation: true,
                    },
                ],
            },
            QueryHit {
                module_id: MODULE_ID.into(),
                id: "config_sync.now".into(),
                icon: "sync".into(),
                icon_image: None,
                title: "立即同步配置".into(),
                meta: Some("拉取合并并推送加密信箱".into()),
                inline_answer: None,
                score: score.saturating_sub(5),
                signal,
                primary_action: Action {
                    id: "sync.now".into(),
                    label: "立即同步".into(),
                    icon: "sync".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: vec![],
            },
            QueryHit {
                module_id: MODULE_ID.into(),
                id: "config_sync.rollback".into(),
                icon: "history".into(),
                icon_image: None,
                title: "回滚最近配置快照".into(),
                meta: Some(format!("可用快照 {snap_count} 个")),
                inline_answer: None,
                score: score.saturating_sub(10),
                signal: RowSignal::None,
                primary_action: Action {
                    id: "sync.rollback_latest".into(),
                    label: "回滚快照".into(),
                    icon: "history".into(),
                    shortcut: None,
                    requires_confirmation: true,
                },
                secondary_actions: vec![],
            },
        ]
    }

    fn open_surface(
        &self,
        _entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        Ok(self.build_surface())
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            "sync.open_settings" => Ok(ActionOutcome::OpenSurface(self.build_surface())),
            "sync.push" => {
                self.handle
                    .push_to_mailbox()
                    .map_err(ModuleError::Execution)?;
                Ok(ActionOutcome::StatusHint("已推送加密配置到同步信箱".into()))
            }
            "sync.pull" => {
                let msg = match self
                    .handle
                    .pull_and_merge_from_mailbox()
                    .map_err(ModuleError::Execution)?
                {
                    Some(diff) => format!(
                        "已合并同步配置（新增工作区 {}，快捷链接 {}）",
                        diff.added_workspaces.len(),
                        diff.added_quicklinks.len()
                    ),
                    None => "同步信箱暂无新配置".into(),
                };
                Ok(ActionOutcome::StatusHint(msg))
            }
            "sync.now" => {
                let pulled = self
                    .handle
                    .pull_and_merge_from_mailbox()
                    .map_err(ModuleError::Execution)?;
                self.handle
                    .push_to_mailbox()
                    .map_err(ModuleError::Execution)?;
                let msg = match pulled {
                    Some(diff) => format!(
                        "同步完成（新增工作区 {}，快捷链接 {}）",
                        diff.added_workspaces.len(),
                        diff.added_quicklinks.len()
                    ),
                    None => "同步完成（已推送当前配置）".into(),
                };
                Ok(ActionOutcome::StatusHint(msg))
            }
            "sync.rollback_latest" => {
                let info = self
                    .handle
                    .rollback_latest()
                    .map_err(ModuleError::Execution)?;
                Ok(ActionOutcome::StatusHint(format!(
                    "已回滚到快照 {}",
                    info.id
                )))
            }
            other => Err(ModuleError::InvalidPayload(format!(
                "未知同步动作: {other}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use nookim_kernel::{LogicalWorkspace, Quicklink, SharedConfig};
    use nookim_sdk::{PermissionReport, TargetPrivilege};

    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir(label: &str) -> PathBuf {
        let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "nookim-mod-config-sync-{label}-{}-{}",
            std::process::id(),
            seq
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn envelope_encrypt_decrypt_and_aad_rejection() {
        let (_, key) = create_chain("mac-dev", "macos");
        let (_, wrong_key) = create_chain("other-dev", "windows");
        let plaintext = br#"{"theme":"anodized_silver"}"#;

        let env = encrypt_envelope(&key, "chain123", 1, plaintext).unwrap();
        assert_eq!(env.version, ENVELOPE_VERSION);
        assert_eq!(env.chain_id, "chain123");
        assert_eq!(env.epoch, 1);

        let dec = decrypt_envelope(&key, &env).unwrap();
        assert_eq!(dec, plaintext);

        assert!(decrypt_envelope(&wrong_key, &env).is_err());

        let mut wrong_epoch = env.clone();
        wrong_epoch.epoch = 2;
        assert!(decrypt_envelope(&key, &wrong_epoch).is_err());

        let mut wrong_chain = env.clone();
        wrong_chain.chain_id = "chain999".into();
        assert!(decrypt_envelope(&key, &wrong_chain).is_err());

        let mut wrong_ver = env.clone();
        wrong_ver.version = 99;
        assert!(decrypt_envelope(&key, &wrong_ver).is_err());

        let env2 = encrypt_envelope(&key, "chain123", 1, plaintext).unwrap();
        assert_ne!(env.nonce_b64, env2.nonce_b64);
    }

    #[test]
    fn join_phrase_round_trip_and_invalid_input() {
        let (meta, key) = create_chain("work-mac", "macos");
        let phrase = encode_join_phrase(&meta.chain_id, meta.epoch, &key);
        assert!(phrase.starts_with(JOIN_PHRASE_PREFIX));
        assert!(!phrase.contains('+') && !phrase.contains('/') && !phrase.contains('='));

        let (cid, epoch, decoded_key) = decode_join_phrase(&phrase).unwrap();
        assert_eq!(cid, meta.chain_id);
        assert_eq!(epoch, meta.epoch);
        assert_eq!(decoded_key, key);

        assert!(decode_join_phrase("INVALID:abc").is_err());
        assert!(decode_join_phrase("NKSC1:short").is_err());
        assert!(decode_join_phrase("NKSC1:!!!").is_err());
    }

    #[test]
    fn member_removal_rotates_epoch_and_locks_out_old_key() {
        let (mut meta, old_key) = create_chain("device-a", "macos");
        meta.members.push(SyncMember {
            device_id: "dev-b".into(),
            device_name: "device-b".into(),
            os: "windows".into(),
            joined_at_ms: 1234,
        });

        assert!(rotate_on_remove_member(&mut meta, "nonexistent").is_none());
        assert_eq!(meta.epoch, 1);

        let new_key = rotate_on_remove_member(&mut meta, "dev-b").unwrap();
        assert_eq!(meta.epoch, 2);
        assert_eq!(meta.members.len(), 1);
        assert_ne!(new_key, old_key);

        let env = encrypt_envelope(&new_key, &meta.chain_id, meta.epoch, b"secret-v2").unwrap();
        assert!(decrypt_envelope(&old_key, &env).is_err());
        assert_eq!(decrypt_envelope(&new_key, &env).unwrap(), b"secret-v2");
    }

    #[test]
    fn lww_merge_unions_entities_and_breaks_ties_deterministically() {
        let mut local = SharedConfig::default();
        local.theme = "smoked_titanium".into();
        local.window_gap_px = 4;
        local.ai_model_mirror = "modelscope".into();
        local.link_auto_accept_trusted = true;
        local.sync_auto_enabled = false;
        local.workspaces = vec![
            LogicalWorkspace {
                id: "ws.shared".into(),
                label: "Local Label".into(),
                alias: Some("loc".into()),
            },
            LogicalWorkspace {
                id: "ws.local".into(),
                label: "Only Local".into(),
                alias: None,
            },
        ];
        local.quicklinks = vec![Quicklink {
            id: "ql.shared".into(),
            title: "Local QL".into(),
            url_template: "https://local.example/{query}".into(),
            keyword: Some("l".into()),
        }];
        local.favorites = vec!["a".into(), "b".into()];

        let mut remote = local.clone();
        remote.theme = "anodized_silver".into();
        remote.window_gap_px = 12;
        remote.ai_model_mirror = "huggingface".into();
        remote.link_auto_accept_trusted = false;
        remote.sync_auto_enabled = true;
        remote.workspaces = vec![
            LogicalWorkspace {
                id: "ws.shared".into(),
                label: "Remote Label".into(),
                alias: Some("rem".into()),
            },
            LogicalWorkspace {
                id: "ws.remote".into(),
                label: "Only Remote".into(),
                alias: None,
            },
        ];
        remote.quicklinks = vec![
            Quicklink {
                id: "ql.shared".into(),
                title: "Remote QL".into(),
                url_template: "https://remote.example/{query}".into(),
                keyword: Some("r".into()),
            },
            Quicklink {
                id: "ql.new".into(),
                title: "New QL".into(),
                url_template: "https://new.example/{query}".into(),
                keyword: Some("n".into()),
            },
        ];
        remote.favorites = vec!["b".into(), "c".into(), "a".into()];

        let merged_remote_newer =
            merge_shared_lww(&local, 100, "dev-a", &remote, 200, "dev-b");
        assert_eq!(merged_remote_newer.theme, "anodized_silver");
        assert_eq!(merged_remote_newer.window_gap_px, 12);
        assert_eq!(merged_remote_newer.ai_model_mirror, "huggingface");
        assert!(!merged_remote_newer.link_auto_accept_trusted);
        assert!(merged_remote_newer.sync_auto_enabled);
        assert_eq!(merged_remote_newer.workspaces.len(), 3);
        assert_eq!(merged_remote_newer.workspaces[0].label, "Remote Label");
        assert_eq!(merged_remote_newer.quicklinks.len(), 2);
        assert_eq!(merged_remote_newer.quicklinks[0].title, "Remote QL");
        assert_eq!(merged_remote_newer.favorites, vec!["a", "b", "c"]);

        let merged_tie_remote_wins =
            merge_shared_lww(&local, 100, "dev-a", &remote, 100, "dev-z");
        assert_eq!(merged_tie_remote_wins.theme, "anodized_silver");
        assert_eq!(merged_tie_remote_wins.workspaces[0].label, "Remote Label");

        let merged_tie_local_wins =
            merge_shared_lww(&local, 100, "dev-z", &remote, 100, "dev-a");
        assert_eq!(merged_tie_local_wins.theme, "smoked_titanium");
        assert_eq!(merged_tie_local_wins.workspaces[0].label, "Local Label");
        assert_eq!(merged_tie_local_wins.workspaces.len(), 3);
        assert_eq!(merged_tie_local_wins.quicklinks.len(), 2);
    }

    #[test]
    fn diff_preview_and_device_config_strict_isolation() {
        let base = unique_temp_dir("diff-iso");
        let dir_mac = base.join("mac");
        let dir_win = base.join("win");
        let existing_local_repo = base.join("repo-existing");
        fs::create_dir_all(&existing_local_repo).unwrap();

        let mut mac_cfg = ConfigService::load_or_create(&dir_mac, "macos").unwrap();
        mac_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.existing".into(),
            label: "Existing".into(),
            alias: None,
        });
        mac_cfg.device.device_name = "MAC-PRIVATE".into();
        mac_cfg.device.workspace_paths.insert(
            "ws.existing".into(),
            existing_local_repo.to_string_lossy().to_string(),
        );
        mac_cfg.device.sync_mailbox_dir = Some("/private/local/mailbox".into());
        mac_cfg.platform.hotkeys.insert("k".into(), Some("Cmd+K".into()));
        mac_cfg.save_all().unwrap();

        let mut win_cfg = ConfigService::load_or_create(&dir_win, "windows").unwrap();
        win_cfg.shared.theme = "anodized_silver".into();
        win_cfg.shared.window_gap_px = 8;
        win_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.existing".into(),
            label: "Existing Updated".into(),
            alias: Some("ex".into()),
        });
        win_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.new".into(),
            label: "New WS".into(),
            alias: None,
        });
        win_cfg.shared.quicklinks.push(Quicklink {
            id: "ql.extra".into(),
            title: "Extra".into(),
            url_template: "https://example.org/{query}".into(),
            keyword: Some("ex".into()),
        });
        win_cfg.shared.favorites.push("fav1".into());
        win_cfg.device.workspace_paths.insert(
            "ws.new".into(),
            r"D:\WINDOWS-ONLY-SECRET\repo".into(),
        );
        win_cfg.platform.hotkeys.insert("k".into(), Some("Alt+K".into()));
        let bundle = win_cfg.export_bundle();

        let diff_cross_os = compute_bundle_diff(&mac_cfg, &bundle, true);
        assert_eq!(diff_cross_os.added_workspaces, vec!["ws.new"]);
        assert_eq!(diff_cross_os.updated_workspaces, vec!["ws.existing"]);
        assert_eq!(diff_cross_os.added_quicklinks, vec!["ql.extra"]);
        assert_eq!(diff_cross_os.added_favorites, vec!["fav1"]);
        assert!(!diff_cross_os.scalar_changes.is_empty());
        assert_eq!(diff_cross_os.missing_local_workspaces, vec!["ws.new"]);
        assert!(!diff_cross_os.platform_will_apply);

        let applied = merge_bundle(&mut mac_cfg, &bundle, true, 9999, "win-dev").unwrap();
        assert!(!applied.platform_will_apply);
        assert_eq!(mac_cfg.shared.theme, "anodized_silver");
        assert_eq!(mac_cfg.device.device_name, "MAC-PRIVATE");
        assert_eq!(
            mac_cfg.device.sync_mailbox_dir.as_deref(),
            Some("/private/local/mailbox")
        );
        assert!(!mac_cfg.device.workspace_paths.contains_key("ws.new"));
        assert_eq!(
            mac_cfg.platform.hotkeys.get("k").and_then(|v| v.as_deref()),
            Some("Cmd+K")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn snapshots_prune_to_five_and_rollback_preserves_device_local() {
        let base = unique_temp_dir("snapshots");
        let mut cfg = ConfigService::load_or_create(&base, "macos").unwrap();
        cfg.device.device_name = "KEEP-ME-DEVICE".into();
        cfg.device.workspace_paths.insert("ws.1".into(), "/keep/path".into());

        let mut created_ids = Vec::new();
        for i in 0..7u32 {
            cfg.shared.window_gap_px = i;
            cfg.save_all().unwrap();
            let info = create_snapshot(&base, "macos", &format!("snap-{i}")).unwrap();
            created_ids.push(info.id);
        }

        let listed = list_snapshots(&base);
        assert_eq!(listed.len(), MAX_SNAPSHOTS);
        assert_eq!(listed[0].reason, "snap-6");
        assert_eq!(listed[MAX_SNAPSHOTS - 1].reason, "snap-2");

        cfg.shared.window_gap_px = 99;
        cfg.device.device_name = "CURRENT-DEVICE".into();
        cfg.save_all().unwrap();

        let target_id = &listed[2].id;
        rollback_snapshot(&base, "macos", target_id).unwrap();

        let reloaded = ConfigService::load_or_create(&base, "macos").unwrap();
        assert_eq!(reloaded.shared.window_gap_px, 4);
        assert_eq!(reloaded.device.device_name, "CURRENT-DEVICE");
        assert_eq!(
            reloaded.device.workspace_paths.get("ws.1").map(String::as_str),
            Some("/keep/path")
        );

        assert!(rollback_snapshot(&base, "macos", "../escape").is_err());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_mailbox_encrypted_sync_round_trip_and_isolation() {
        let base = unique_temp_dir("mailbox-rt");
        let dir_a = base.join("dev-a");
        let dir_b = base.join("dev-b");
        let mailbox_dir = base.join("mailbox");

        let mut cfg_a = ConfigService::load_or_create(&dir_a, "macos").unwrap();
        cfg_a.shared.theme = "anodized_silver".into();
        cfg_a.shared.window_gap_px = 6;
        cfg_a.shared.sync_include_platform_same_os = true;
        cfg_a.shared.workspaces.push(LogicalWorkspace {
            id: "ws.alpha".into(),
            label: "Alpha".into(),
            alias: None,
        });
        cfg_a.device.sync_mailbox_dir = Some(mailbox_dir.to_string_lossy().to_string());
        cfg_a.device.workspace_paths.insert(
            "ws.alpha".into(),
            "/SUPER/SECRET/LOCAL/PATH".into(),
        );
        cfg_a.save_all().unwrap();

        let mut cfg_b = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        cfg_b.shared.sync_include_platform_same_os = true;
        cfg_b.device.device_name = "DEV-B-LOCAL".into();
        cfg_b.device.sync_mailbox_dir = Some(mailbox_dir.to_string_lossy().to_string());
        cfg_b.save_all().unwrap();

        let storage_a = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let storage_b = Arc::new(ScopedStorage::open_in_memory().unwrap());

        let handle_a = ConfigSyncHandle::new_with_memory_key_store(&dir_a, "macos", storage_a);
        let handle_b = ConfigSyncHandle::new_with_memory_key_store(&dir_b, "macos", storage_b);

        let meta_a = handle_a.create_new_chain("Mac-A").unwrap();
        let phrase = handle_a.export_join_phrase().unwrap();
        handle_b.join_with_phrase(&phrase, "Mac-B").unwrap();

        handle_a.push_to_mailbox().unwrap();

        let env = read_local_mailbox(&mailbox_dir, &meta_a.chain_id)
            .unwrap()
            .unwrap();
        let env_raw = serde_json::to_string(&env).unwrap();
        assert!(!env_raw.contains("anodized_silver"));
        assert!(!env_raw.contains("SUPER/SECRET/LOCAL/PATH"));
        assert!(!env_raw.contains("ws.alpha"));

        let diff = handle_b.pull_and_merge_from_mailbox().unwrap().unwrap();
        assert_eq!(diff.added_workspaces, vec!["ws.alpha"]);
        assert!(diff.platform_will_apply);

        let reloaded_b = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        assert_eq!(reloaded_b.shared.theme, "anodized_silver");
        assert_eq!(reloaded_b.shared.window_gap_px, 6);
        assert_eq!(reloaded_b.device.device_name, "DEV-B-LOCAL");
        assert!(!reloaded_b.device.workspace_paths.contains_key("ws.alpha"));
        assert_eq!(handle_b.list_snapshots().len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn module_manifest_query_and_actions_work() {
        let base = unique_temp_dir("module");
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = ConfigSyncHandle::new_with_memory_key_store(&base, "macos", storage);
        let module = ConfigSyncModule::new(handle);

        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.config_sync");
        assert_eq!(manifest.name, "多设备配置同步");
        assert_eq!(manifest.triggers, &["sync", "同步"]);
        assert_eq!(manifest.mcp_policy, McpExposurePolicy::Disabled);

        let empty_hits = module.query(&QueryContext {
            raw_input: "   ".into(),
            clipboard: None,
        });
        assert!(empty_hits.is_empty());

        let hits = module.query(&QueryContext {
            raw_input: "sync".into(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 3);
        assert_eq!(hits[0].primary_action.id, "sync.open_settings");

        let zh_hits = module.query(&QueryContext {
            raw_input: "同步".into(),
            clipboard: None,
        });
        assert_eq!(zh_hits.len(), 3);

        let ctx = ModuleContext {
            module_id: MODULE_ID.into(),
            data_dir: base.clone(),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Unknown,
            },
        };
        let outcome = module
            .execute("sync.open_settings", Payload::Empty, &ctx)
            .unwrap();
        assert!(matches!(outcome, ActionOutcome::OpenSurface(_)));

        module.handle().create_new_chain("Mac-Test").unwrap();
        let meta = module.handle().current_chain_meta().unwrap();
        assert_eq!(meta.epoch, 1);
        module.handle().leave_chain().unwrap();
        assert!(module.handle().current_chain_meta().is_none());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn preview_and_merge_bundle_file_creates_snapshot_and_merges() {
        let base = unique_temp_dir("bundle-file");
        let dir_a = base.join("a");
        let dir_b = base.join("b");
        let bundle_path = base.join("bundle.json");

        let mut cfg_a = ConfigService::load_or_create(&dir_a, "macos").unwrap();
        cfg_a.shared.theme = "anodized_silver".into();
        cfg_a.shared.workspaces.push(LogicalWorkspace {
            id: "ws.file".into(),
            label: "File WS".into(),
            alias: None,
        });
        cfg_a.save_all().unwrap();
        cfg_a.export_bundle_to_file(&bundle_path).unwrap();

        let _cfg_b = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = ConfigSyncHandle::new_with_memory_key_store(&dir_b, "macos", storage);

        let preview = handle.preview_bundle_file(&bundle_path).unwrap();
        assert_eq!(preview.added_workspaces, vec!["ws.file"]);

        let merged = handle.merge_bundle_file(&bundle_path, false).unwrap();
        assert_eq!(merged.added_workspaces, vec!["ws.file"]);
        assert_eq!(handle.list_snapshots().len(), 1);

        let reloaded = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        assert_eq!(reloaded.shared.theme, "anodized_silver");
        assert!(reloaded.shared.workspaces.iter().any(|w| w.id == "ws.file"));

        let rolled = handle.rollback_latest().unwrap();
        assert!(!rolled.id.is_empty());
        let after_rb = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        assert_eq!(after_rb.shared.theme, "smoked_titanium");
        assert!(after_rb.shared.workspaces.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn stale_epoch_rejected_and_http_url_scheme_validated() {
        let base = unique_temp_dir("epoch-http");
        let dir_a = base.join("a");
        let dir_b = base.join("b");
        let mailbox_dir = base.join("mailbox");

        let mut cfg_a = ConfigService::load_or_create(&dir_a, "macos").unwrap();
        cfg_a.device.sync_mailbox_dir = Some(mailbox_dir.to_string_lossy().to_string());
        cfg_a.save_all().unwrap();

        let mut cfg_b = ConfigService::load_or_create(&dir_b, "macos").unwrap();
        cfg_b.device.sync_mailbox_dir = Some(mailbox_dir.to_string_lossy().to_string());
        cfg_b.save_all().unwrap();

        let handle_a = ConfigSyncHandle::new_with_memory_key_store(
            &dir_a,
            "macos",
            Arc::new(ScopedStorage::open_in_memory().unwrap()),
        );
        let handle_b = ConfigSyncHandle::new_with_memory_key_store(
            &dir_b,
            "macos",
            Arc::new(ScopedStorage::open_in_memory().unwrap()),
        );

        let meta_a = handle_a.create_new_chain("Mac-A").unwrap();
        let phrase = handle_a.export_join_phrase().unwrap();
        let meta_b = handle_b.join_with_phrase(&phrase, "Mac-B").unwrap();

        handle_b.push_to_mailbox().unwrap();

        let mut meta_with_b = meta_a.clone();
        meta_with_b.members.push(meta_b.members[0].clone());
        let new_key = rotate_on_remove_member(&mut meta_with_b, &meta_b.members[0].device_id).unwrap();
        handle_a.persist_meta(&meta_with_b).unwrap();
        handle_a.set_in_memory_key(Some(new_key));
        if let Ok(mut guard) = handle_a.inner.lock() {
            guard.meta = Some(meta_with_b);
        }

        assert!(handle_a.pull_and_merge_from_mailbox().is_err());

        let env = encrypt_envelope(&new_key, &meta_a.chain_id, 2, b"{}").unwrap();
        assert!(push_http_mailbox("ftp://invalid.example", &meta_a.chain_id, &env).is_err());
        assert!(pull_http_mailbox("invalid-url", &meta_a.chain_id).is_err());

        let _ = fs::remove_dir_all(&base);
    }
}
