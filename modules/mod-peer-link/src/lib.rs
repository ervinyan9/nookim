pub mod diagnostics;
pub mod engine;
pub mod transfer;
pub mod trust;

use std::path::Path;
use std::sync::Arc;

use nookim_kernel::ScopedStorage;
use nookim_sdk::{
    Action, ActionOutcome, Capability, ListRow, McpExposurePolicy, ModuleContext, ModuleError,
    ModuleManifest, ModuleResult, NookimModule, Payload, PermissionKind, QueryContext, QueryHit,
    RowSignal, SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};

pub use diagnostics::{
    InterfaceKind, InterfaceSummary, NetworkDiagnostics, build_diagnostics_from_snapshots,
    classify_interface_kind, diagnose_network, matches_tun_keyword,
};
pub use engine::{
    PeerLinkConfig, PeerLinkEngine, PeerLinkState, TransferDirection, TransferOutcome,
    TransferRecord, TransferStatus, run_proxy_command_tunnel,
};
pub use transfer::{
    ALPN_DROP, ALPN_STATUS, ALPN_TUNNEL, CHUNK_SIZE_BYTES, DEFAULT_RELAY_CONFIRM_MB, DropAck,
    DropDecision, DropMeta, DropPayloadKind, MAX_FRAME_JSON_BYTES, MAX_TEXT_DROP_BYTES,
    PeerStatusInfo, TunnelRequest, TunnelResponse, compute_bytes_blake3_hex,
    compute_file_blake3_hex, evaluate_relay_gate, generate_ssh_proxy_snippet,
    sanitize_incoming_filename, validate_tunnel_request, verify_and_commit_part_file,
};
pub use trust::{
    DEFAULT_ALLOWED_TUNNEL_PORTS, MODULE_NAMESPACE, PAIRING_CODE_TTL_MS, PairingCode,
    SECRET_KEY_ACCOUNT, TRUSTED_PEERS_STORAGE_KEY, TrustStore, TrustedPeer, constant_time_eq,
    load_or_create_secret_key_bytes, load_or_create_secret_key_with, now_unix_ms,
};

pub const MODULE_ID: &str = "builtin.peer_link";
pub const SURFACE_MAIN_ID: &str = "peer_link.main";
pub const ACTION_OPEN: &str = "peer_link.open";
pub const ACTION_DIAGNOSE: &str = "peer_link.diagnose";
pub const ACTION_START: &str = "peer_link.start";
pub const ACTION_STOP: &str = "peer_link.stop";
pub const ACTION_NEW_PAIRING_CODE: &str = "peer_link.pairing_code";

#[derive(Clone)]
pub struct PeerLinkHandle {
    engine: PeerLinkEngine,
}

impl PeerLinkHandle {
    pub fn new(storage: Arc<ScopedStorage>, config: PeerLinkConfig) -> Self {
        Self {
            engine: PeerLinkEngine::new(storage, config),
        }
    }

    pub fn engine(&self) -> &PeerLinkEngine {
        &self.engine
    }

    pub fn trust_store(&self) -> &TrustStore {
        self.engine.trust_store()
    }

    pub fn state(&self) -> PeerLinkState {
        self.engine.state()
    }

    pub fn start_daemon(&self) -> Result<PeerLinkState, String> {
        self.engine.start_daemon()
    }

    pub fn stop_daemon(&self) {
        self.engine.stop_daemon();
    }

    pub fn diagnose(&self) -> NetworkDiagnostics {
        diagnose_network()
    }

    pub fn new_pairing_code(&self) -> PairingCode {
        PairingCode::generate(now_unix_ms())
    }

    pub fn trusted_peers(&self) -> Vec<TrustedPeer> {
        self.engine.trust_store().list()
    }

    pub fn pending_transfers(&self) -> Vec<TransferRecord> {
        self.engine.pending_transfers()
    }

    pub fn send_text(
        &self,
        peer_id_or_alias: &str,
        text: &str,
        confirm_relay: bool,
    ) -> Result<TransferOutcome, String> {
        self.engine.send_text(peer_id_or_alias, text, confirm_relay)
    }

    pub fn send_file(
        &self,
        peer_id_or_alias: &str,
        path: &Path,
        confirm_relay: bool,
    ) -> Result<TransferOutcome, String> {
        self.engine.send_file(peer_id_or_alias, path, confirm_relay)
    }

    pub fn build_main_surface(&self) -> UiSurfaceHandle {
        let mut items = Vec::new();
        let (state_title, state_meta, state_signal) = match self.state() {
            PeerLinkState::Stopped => ("互联引擎未启动".to_string(), Some("点击启用后接受隔空传送".to_string()), RowSignal::None),
            PeerLinkState::Running { node_id, relay_url } => {
                let short: String = node_id.chars().take(12).collect();
                let meta = match relay_url {
                    Some(url) => format!("节点 {short} · 自定义中继 {url}"),
                    None => format!("节点 {short} · 默认中继"),
                };
                ("互联引擎运行中".to_string(), Some(meta), RowSignal::Ok)
            }
            PeerLinkState::Error(err) => ("互联引擎异常".to_string(), Some(err), RowSignal::Err),
        };
        items.push(ListRow {
            id: "peer_link.status".to_string(),
            icon: "link".to_string(),
            title: state_title,
            meta: state_meta,
            shortcut: None,
            signal: state_signal,
        });

        for peer in self.trusted_peers() {
            let ports = peer
                .allowed_ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(",");
            items.push(ListRow {
                id: format!("peer:{}", peer.node_id),
                icon: "device".to_string(),
                title: peer.alias,
                meta: Some(format!("{} · 允许端口 [{ports}]", &peer.node_id.chars().take(10).collect::<String>())),
                shortcut: None,
                signal: RowSignal::Ok,
            });
        }

        for record in self.pending_transfers().into_iter().take(20) {
            let dir_label = match record.direction {
                TransferDirection::Incoming => "接收",
                TransferDirection::Outgoing => "发送",
            };
            let path_label = if record.is_direct { "直连" } else { "中继" };
            let signal = match record.status {
                TransferStatus::Completed => RowSignal::Ok,
                TransferStatus::NeedsConfirm => RowSignal::Warn,
                TransferStatus::Failed => RowSignal::Err,
            };
            items.push(ListRow {
                id: format!("transfer:{}", record.id),
                icon: "drop".to_string(),
                title: format!("{dir_label} · {}", record.name),
                meta: Some(format!("{} · {} · {} B", record.peer_alias, path_label, record.size_bytes)),
                shortcut: None,
                signal,
            });
        }

        UiSurfaceHandle::new(
            MODULE_ID,
            SURFACE_MAIN_ID,
            UiSurfaceSpec::DropGrid { items },
        )
    }
}

pub struct PeerLinkModule {
    manifest: ModuleManifest,
    handle: PeerLinkHandle,
}

impl PeerLinkModule {
    pub fn new(handle: PeerLinkHandle) -> Self {
        Self {
            manifest: ModuleManifest {
                id: MODULE_ID,
                name: "隔空传送与互联",
                icon: "link",
                triggers: &["drop", "传送", "隔空", "link", "tunnel"],
                capabilities: &[Capability::DropTransfer],
                required_permissions: &[PermissionKind::LocalNetwork],
                supported_os: SupportedOs::All,
                default_enabled: false,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle,
        }
    }

    pub fn handle(&self) -> &PeerLinkHandle {
        &self.handle
    }
}

impl NookimModule for PeerLinkModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn on_disable(&self) -> ModuleResult<()> {
        self.handle.stop_daemon();
        Ok(())
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim().to_ascii_lowercase();
        let raw_trimmed = input.raw_input.trim();
        let matched = self.manifest.triggers.iter().any(|t| {
            q == *t
                || q.starts_with(&format!("{t} "))
                || raw_trimmed == *t
                || raw_trimmed.starts_with(&format!("{t} "))
                || (!q.is_empty() && t.contains(&q))
        });
        if !matched {
            return Vec::new();
        }

        let peer_count = self.handle.trusted_peers().len();
        let signal = match self.handle.state() {
            PeerLinkState::Running { .. } => RowSignal::Ok,
            PeerLinkState::Error(_) => RowSignal::Err,
            PeerLinkState::Stopped => RowSignal::None,
        };
        let state_text = match self.handle.state() {
            PeerLinkState::Running { .. } => format!("运行中 · {peer_count} 台信任设备"),
            PeerLinkState::Error(_) => "状态异常".to_string(),
            PeerLinkState::Stopped => format!("未启动 · {peer_count} 台信任设备"),
        };

        vec![QueryHit {
            module_id: MODULE_ID.to_string(),
            id: SURFACE_MAIN_ID.to_string(),
            icon: "link".to_string(),
            icon_image: None,
            title: "隔空传送与互联".to_string(),
            meta: Some(state_text),
            inline_answer: None,
            score: 88,
            signal,
            primary_action: Action {
                id: ACTION_OPEN.to_string(),
                label: "打开面板".to_string(),
                icon: "link".to_string(),
                shortcut: None,
                requires_confirmation: false,
            },
            secondary_actions: vec![
                Action {
                    id: ACTION_DIAGNOSE.to_string(),
                    label: "网络与代理诊断".to_string(),
                    icon: "activity".to_string(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                Action {
                    id: ACTION_NEW_PAIRING_CODE.to_string(),
                    label: "生成配对码".to_string(),
                    icon: "key".to_string(),
                    shortcut: None,
                    requires_confirmation: false,
                },
            ],
        }]
    }

    fn open_surface(
        &self,
        entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        if entry_id == SURFACE_MAIN_ID || entry_id.is_empty() {
            Ok(self.handle.build_main_surface())
        } else {
            Err(ModuleError::Execution(format!("未知视图入口：{entry_id}")))
        }
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        match action_id {
            ACTION_OPEN => Ok(ActionOutcome::OpenSurface(self.handle.build_main_surface())),
            ACTION_DIAGNOSE => {
                let diag = self.handle.diagnose();
                let summary = if diag.tun_detected {
                    format!(
                        "{} · {} · 检测到 TUN（{}）",
                        diag.active_link_hint,
                        diag.system_proxy_summary,
                        diag.tun_names.join("、")
                    )
                } else {
                    format!("{} · {}", diag.active_link_hint, diag.system_proxy_summary)
                };
                Ok(ActionOutcome::StatusHint(summary))
            }
            ACTION_START => match self.handle.start_daemon() {
                Ok(PeerLinkState::Running { node_id, .. }) => {
                    let short: String = node_id.chars().take(12).collect();
                    Ok(ActionOutcome::StatusHint(format!("互联引擎已启动（{short}）")))
                }
                Ok(_) => Ok(ActionOutcome::StatusHint("互联引擎已启动".to_string())),
                Err(err) => Err(ModuleError::Execution(err)),
            },
            ACTION_STOP => {
                self.handle.stop_daemon();
                Ok(ActionOutcome::StatusHint("互联引擎已停止".to_string()))
            }
            ACTION_NEW_PAIRING_CODE => {
                let code = self.handle.new_pairing_code();
                Ok(ActionOutcome::CopyToClipboard(code.code))
            }
            _ => Err(ModuleError::InvalidPayload(format!("不支持的动作：{action_id}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::Arc;

    use netdev::interface::types::InterfaceType;
    use nookim_kernel::ScopedStorage;
    use nookim_sdk::{
        ModuleContext, NookimModule, PermissionReport, QueryContext, TargetPrivilege, UiSurfaceSpec,
    };

    use super::*;

    fn test_temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nookim-peer-link-{label}-{}-{}",
            std::process::id(),
            now_unix_ms()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn pairing_code_format_verify_and_expiry() {
        let now = 1_700_000_000_000;
        let code = PairingCode::generate(now);
        assert_eq!(code.code.len(), 6);
        assert!(code.code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(code.expires_at_ms - code.created_at_ms, PAIRING_CODE_TTL_MS);

        assert!(!code.is_expired(now + PAIRING_CODE_TTL_MS - 1));
        assert!(code.verify(&code.code, now + 1000));
        assert!(code.verify(&format!(" {} ", code.code), now + 1000));
        assert!(!code.verify("000000x", now + 1000));
        assert!(!code.verify("12345", now + 1000));

        assert!(code.is_expired(now + PAIRING_CODE_TTL_MS));
        assert!(!code.verify(&code.code, now + PAIRING_CODE_TTL_MS));
    }

    #[test]
    fn trust_store_crud_and_persistence() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let store = TrustStore::new(storage.clone());
        assert!(store.list().is_empty());

        let peer = TrustedPeer::new("node-abc-123", "MacBook Pro", 100);
        store.upsert(peer.clone()).unwrap();
        assert!(store.is_trusted("node-abc-123"));
        assert_eq!(store.allowed_ports_for("node-abc-123"), Some(vec![22]));
        assert_eq!(
            store.find_by_id_or_alias("macbook pro").unwrap().node_id,
            "node-abc-123"
        );

        assert!(store.set_allowed_ports("node-abc-123", vec![2222, 22, 0, 22]).unwrap());
        let reloaded = TrustStore::new(storage);
        let fetched = reloaded.get("node-abc-123").unwrap();
        assert_eq!(fetched.allowed_ports, vec![22, 2222]);
        assert!(fetched.allows_port(22));
        assert!(!fetched.allows_port(8080));

        assert!(reloaded.remove("node-abc-123").unwrap());
        assert!(!reloaded.is_trusted("node-abc-123"));
        assert!(!reloaded.remove("node-abc-123").unwrap());
    }

    #[test]
    fn secret_key_loader_reuses_and_persists_32_bytes() {
        let saved = std::cell::RefCell::new(None::<(String, Vec<u8>)>);
        let first = load_or_create_secret_key_with(
            true,
            |_| None,
            |acct, bytes| {
                *saved.borrow_mut() = Some((acct.to_string(), bytes.to_vec()));
            },
        );
        assert_eq!(first.len(), 32);
        let (acct, persisted) = saved.borrow().clone().unwrap();
        assert_eq!(acct, SECRET_KEY_ACCOUNT);
        assert_eq!(persisted, first);

        let reused = load_or_create_secret_key_with(true, |_| Some(first.clone()), |_, _| {
            panic!("should not overwrite existing valid key");
        });
        assert_eq!(reused, first);

        let ephemeral = load_or_create_secret_key_with(
            false,
            |_| panic!("should not touch keychain when disabled"),
            |_, _| panic!("should not write keychain when disabled"),
        );
        assert_eq!(ephemeral.len(), 32);
    }

    #[test]
    fn sanitize_incoming_filename_blocks_traversal() {
        assert_eq!(sanitize_incoming_filename("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_incoming_filename(r"C:\temp\..\evil.exe"), "evil.exe");
        assert_eq!(sanitize_incoming_filename("hello\0world.txt"), "helloworld.txt");
        assert_eq!(sanitize_incoming_filename(".."), "file.bin");
        assert_eq!(sanitize_incoming_filename("/"), "file.bin");
        assert_eq!(sanitize_incoming_filename(""), "file.bin");
        assert_eq!(sanitize_incoming_filename("报告 2026.pdf"), "报告 2026.pdf");
    }

    #[test]
    fn verify_and_commit_part_file_match_and_mismatch() {
        let dir = test_temp_dir("blake3");
        let content = vec![0x5Au8; CHUNK_SIZE_BYTES * 2 + 123];
        let hash = compute_bytes_blake3_hex(&content);

        let part_ok = dir.join("ok.bin.part");
        let final_ok = dir.join("nested").join("ok.bin");
        fs::write(&part_ok, &content).unwrap();
        verify_and_commit_part_file(&part_ok, &final_ok, &hash).unwrap();
        assert!(!part_ok.exists());
        assert_eq!(fs::read(&final_ok).unwrap(), content);

        let part_bad = dir.join("bad.bin.part");
        let final_bad = dir.join("bad.bin");
        fs::write(&part_bad, &content).unwrap();
        let err = verify_and_commit_part_file(&part_bad, &final_bad, "deadbeef").unwrap_err();
        assert!(err.contains("BLAKE3"));
        assert!(!part_bad.exists());
        assert!(!final_bad.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn evaluate_relay_gate_enforces_limit_only_on_relay() {
        let twenty_mb = 20 * 1024 * 1024;
        assert_eq!(
            evaluate_relay_gate(true, twenty_mb + 1, 20),
            DropDecision::Accepted
        );
        assert_eq!(
            evaluate_relay_gate(false, twenty_mb, 20),
            DropDecision::Accepted
        );
        assert_eq!(
            evaluate_relay_gate(false, twenty_mb + 1, 20),
            DropDecision::NeedsRelayConfirm {
                size_bytes: twenty_mb + 1,
                limit_bytes: twenty_mb,
            }
        );
    }

    #[test]
    fn tunnel_validation_and_ssh_snippet_generation() {
        assert!(validate_tunnel_request(true, 22, &[22]).is_ok());
        assert!(validate_tunnel_request(false, 22, &[22]).is_err());
        assert!(validate_tunnel_request(true, 3389, &[22]).is_err());
        assert!(validate_tunnel_request(true, 0, &[0, 22]).is_err());

        let snippet = generate_ssh_proxy_snippet("home-mac\nInjected", Some("ervin"), "node123", 22);
        assert!(snippet.contains("Host home-macInjected"));
        assert!(snippet.contains("User ervin"));
        assert!(snippet.contains("ProxyCommand nookim --peer-tunnel node123 --port 22"));
    }

    #[test]
    fn diagnostics_classifies_tun_and_generates_bypass_advice() {
        assert_eq!(
            classify_interface_kind("utun4", None, None, InterfaceType::Unknown, false, false),
            InterfaceKind::VirtualTunTap
        );
        assert_eq!(
            classify_interface_kind("Mihomo", Some("Clash Meta"), None, InterfaceType::Ethernet, false, false),
            InterfaceKind::VirtualTunTap
        );
        assert_eq!(
            classify_interface_kind("wintun0", None, None, InterfaceType::Unknown, false, false),
            InterfaceKind::VirtualTunTap
        );
        assert_eq!(
            classify_interface_kind("en0", Some("Wi-Fi"), None, InterfaceType::Wireless80211, false, false),
            InterfaceKind::Wifi
        );
        assert_eq!(
            classify_interface_kind("eth0", None, None, InterfaceType::Ethernet, false, false),
            InterfaceKind::Ethernet
        );
        assert_eq!(
            classify_interface_kind("lo0", None, None, InterfaceType::Loopback, true, false),
            InterfaceKind::Loopback
        );

        let diag = build_diagnostics_from_snapshots(
            vec![
                InterfaceSummary {
                    name: "en0".to_string(),
                    friendly_name: Some("Wi-Fi".to_string()),
                    kind: InterfaceKind::Wifi,
                    is_up: true,
                    is_default: true,
                    ipv4: vec!["192.168.1.10".to_string()],
                    ipv6: vec![],
                },
                InterfaceSummary {
                    name: "utun9".to_string(),
                    friendly_name: Some("Clash TUN".to_string()),
                    kind: InterfaceKind::VirtualTunTap,
                    is_up: true,
                    is_default: false,
                    ipv4: vec!["198.18.0.1".to_string()],
                    ipv6: vec![],
                },
            ],
            Some((true, "127.0.0.1".to_string(), 7890, String::new())),
            None,
        );
        assert!(diag.tun_detected);
        assert_eq!(diag.tun_names, vec!["utun9 (Clash TUN)"]);
        assert!(diag.system_proxy_enabled);
        assert!(diag.active_link_hint.contains("Wi-Fi"));
        let joined = diag.advice.join(" ");
        assert!(joined.contains("bypass-tun"));
        assert!(joined.contains("192.168.0.0/16"));
        assert!(joined.contains("10.0.0.0/8"));
        assert!(joined.contains("172.16.0.0/12"));
    }

    #[test]
    fn module_manifest_query_and_surface() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = PeerLinkHandle::new(storage, PeerLinkConfig::default());
        let module = PeerLinkModule::new(handle);

        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.peer_link");
        assert_eq!(manifest.name, "隔空传送与互联");
        assert_eq!(
            manifest.triggers,
            &["drop", "传送", "隔空", "link", "tunnel"]
        );

        let hits = module.query(&QueryContext {
            raw_input: "drop".to_string(),
            clipboard: None,
        });
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].module_id, "builtin.peer_link");

        let zh_hits = module.query(&QueryContext {
            raw_input: "隔空".to_string(),
            clipboard: None,
        });
        assert_eq!(zh_hits.len(), 1);

        let miss = module.query(&QueryContext {
            raw_input: "calculator".to_string(),
            clipboard: None,
        });
        assert!(miss.is_empty());

        let ctx = ModuleContext {
            module_id: MODULE_ID.to_string(),
            data_dir: test_temp_dir("ctx"),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        };
        let surface = module.open_surface(SURFACE_MAIN_ID, None, &ctx).unwrap();
        assert_eq!(surface.surface_id, "peer_link.main");
        assert!(matches!(surface.spec, UiSurfaceSpec::DropGrid { .. }));
        let _ = fs::remove_dir_all(&ctx.data_dir);
    }
}
