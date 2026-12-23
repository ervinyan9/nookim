use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use blake3::Hasher;
use iroh::endpoint::{Connection, RecvStream, SendStream, presets};
use iroh::protocol::{AcceptError, ProtocolHandler, Router};
use iroh::{Endpoint, EndpointId, RelayMode, RelayUrl, SecretKey};
use nookim_kernel::ScopedStorage;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot};

use crate::transfer::{
    ALPN_DROP, ALPN_STATUS, ALPN_TUNNEL, CHUNK_SIZE_BYTES, DEFAULT_RELAY_CONFIRM_MB, DropAck,
    DropDecision, DropMeta, DropPayloadKind, MAX_TEXT_DROP_BYTES, PeerStatusInfo, TunnelRequest,
    TunnelResponse, compute_bytes_blake3_hex, compute_file_blake3_hex, evaluate_relay_gate,
    read_json_frame, sanitize_incoming_filename, validate_tunnel_request,
    verify_and_commit_part_file, write_json_frame,
};
use crate::trust::{TrustStore, load_or_create_secret_key_bytes, now_unix_ms};

static NEXT_TRANSFER_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PeerLinkState {
    Stopped,
    Running {
        node_id: String,
        relay_url: Option<String>,
    },
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferDirection {
    Incoming,
    Outgoing,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStatus {
    Completed,
    NeedsConfirm,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRecord {
    pub id: String,
    pub direction: TransferDirection,
    pub peer_id: String,
    pub peer_alias: String,
    pub kind: DropPayloadKind,
    pub name: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
    pub is_direct: bool,
    pub saved_path: Option<PathBuf>,
    pub text_preview: Option<String>,
    pub status: TransferStatus,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferOutcome {
    Sent {
        id: String,
        is_direct: bool,
        blake3_hex: String,
    },
    NeedsConfirm {
        size_bytes: u64,
        limit_bytes: u64,
    },
}

#[derive(Debug, Clone)]
pub struct PeerLinkConfig {
    pub custom_relay_url: Option<String>,
    pub relay_confirm_mb: u64,
    pub receive_dir: PathBuf,
    pub device_alias: String,
    pub use_os_keychain: bool,
}

impl Default for PeerLinkConfig {
    fn default() -> Self {
        let receive_dir = std::env::temp_dir().join("nookim-drop");
        let device_alias = std::env::var("HOSTNAME")
            .or_else(|_| std::env::var("COMPUTERNAME"))
            .unwrap_or_else(|_| "Nookim".to_string());
        Self {
            custom_relay_url: None,
            relay_confirm_mb: DEFAULT_RELAY_CONFIRM_MB,
            receive_dir,
            device_alias,
            use_os_keychain: true,
        }
    }
}

struct DaemonRuntime {
    shutdown_tx: Option<oneshot::Sender<()>>,
    endpoint: Endpoint,
    rt_handle: tokio::runtime::Handle,
    thread: Option<JoinHandle<()>>,
}

struct SharedState {
    config: PeerLinkConfig,
    state: PeerLinkState,
    transfers: Vec<TransferRecord>,
    daemon: Option<DaemonRuntime>,
}

#[derive(Clone)]
pub struct PeerLinkEngine {
    trust_store: TrustStore,
    shared: Arc<Mutex<SharedState>>,
}

impl PeerLinkEngine {
    pub fn new(storage: Arc<ScopedStorage>, config: PeerLinkConfig) -> Self {
        Self {
            trust_store: TrustStore::new(storage),
            shared: Arc::new(Mutex::new(SharedState {
                config,
                state: PeerLinkState::Stopped,
                transfers: Vec::new(),
                daemon: None,
            })),
        }
    }

    pub fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    pub fn state(&self) -> PeerLinkState {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .state
            .clone()
    }

    pub fn config(&self) -> PeerLinkConfig {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .clone()
    }

    pub fn update_config(&self, config: PeerLinkConfig) {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config = config;
    }

    pub fn pending_transfers(&self) -> Vec<TransferRecord> {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transfers
            .clone()
    }

    pub fn clear_pending_transfers(&self) {
        self.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .transfers
            .clear();
    }

    pub fn start_daemon(&self) -> Result<PeerLinkState, String> {
        {
            let guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            if guard.daemon.is_some() {
                return Ok(guard.state.clone());
            }
        }

        let config = self.config();
        let key_bytes = load_or_create_secret_key_bytes(config.use_os_keychain);
        let key_array: [u8; 32] = key_bytes
            .as_slice()
            .try_into()
            .map_err(|_| "节点密钥长度非法".to_string())?;

        let (ready_tx, ready_rx) =
            std::sync::mpsc::channel::<Result<(PeerLinkState, Endpoint, tokio::runtime::Handle, oneshot::Sender<()>), String>>();
        let trust_store = self.trust_store.clone();
        let shared = self.shared.clone();

        let thread = std::thread::Builder::new()
            .name("nookim-peer-link".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(format!("创建异步运行时失败：{err}")));
                        return;
                    }
                };
                let rt_handle = runtime.handle().clone();

                runtime.block_on(async move {
                    let alpns = vec![
                        ALPN_DROP.to_vec(),
                        ALPN_TUNNEL.to_vec(),
                        ALPN_STATUS.to_vec(),
                    ];
                    let endpoint = match build_endpoint(
                        key_array,
                        config.custom_relay_url.as_deref(),
                        alpns,
                    )
                    .await
                    {
                        Ok(ep) => ep,
                        Err(err) => {
                            let _ = ready_tx.send(Err(err));
                            return;
                        }
                    };

                    let node_id = endpoint.id().to_string();
                    let drop_handler = DropProtocolHandler {
                        trust_store: trust_store.clone(),
                        shared: shared.clone(),
                    };
                    let tunnel_handler = TunnelProtocolHandler {
                        trust_store: trust_store.clone(),
                    };
                    let status_handler = StatusProtocolHandler {
                        node_id: node_id.clone(),
                        shared: shared.clone(),
                    };

                    let router = Router::builder(endpoint.clone())
                        .accept(ALPN_DROP, drop_handler)
                        .accept(ALPN_TUNNEL, tunnel_handler)
                        .accept(ALPN_STATUS, status_handler)
                        .spawn();

                    let running_state = PeerLinkState::Running {
                        node_id,
                        relay_url: config.custom_relay_url.clone().filter(|s| !s.trim().is_empty()),
                    };
                    let (shutdown_tx, shutdown_rx) = oneshot::channel::<()>();
                    if ready_tx
                        .send(Ok((
                            running_state,
                            endpoint.clone(),
                            rt_handle,
                            shutdown_tx,
                        )))
                        .is_err()
                    {
                        let _ = router.shutdown().await;
                        return;
                    }

                    let _ = shutdown_rx.await;
                    let _ = router.shutdown().await;
                    endpoint.close().await;
                });
            })
            .map_err(|e| format!("启动互联守护线程失败：{e}"))?;

        match ready_rx.recv_timeout(Duration::from_secs(15)) {
            Ok(Ok((running_state, endpoint, rt_handle, shutdown_tx))) => {
                let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.state = running_state.clone();
                guard.daemon = Some(DaemonRuntime {
                    shutdown_tx: Some(shutdown_tx),
                    endpoint,
                    rt_handle,
                    thread: Some(thread),
                });
                Ok(running_state)
            }
            Ok(Err(err)) => {
                let _ = thread.join();
                let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.state = PeerLinkState::Error(err.clone());
                Err(err)
            }
            Err(_) => {
                let err = "启动互联引擎超时".to_string();
                let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
                guard.state = PeerLinkState::Error(err.clone());
                Err(err)
            }
        }
    }

    pub fn stop_daemon(&self) {
        let daemon = {
            let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.state = PeerLinkState::Stopped;
            guard.daemon.take()
        };
        if let Some(mut runtime) = daemon {
            if let Some(tx) = runtime.shutdown_tx.take() {
                let _ = tx.send(());
            }
            if let Some(thread) = runtime.thread.take() {
                let _ = thread.join();
            }
        }
    }

    pub fn send_text(
        &self,
        peer_id_or_alias: &str,
        text: &str,
        confirm_relay: bool,
    ) -> Result<TransferOutcome, String> {
        let bytes = text.as_bytes();
        if bytes.len() > MAX_TEXT_DROP_BYTES {
            return Err("文本内容超出单次传送上限（4 MB）".to_string());
        }
        let (endpoint, rt_handle) = self.require_running_daemon()?;
        let peer_id = resolve_peer_id(peer_id_or_alias, Some(&self.trust_store))?;
        let config = self.config();
        let blake3_hex = compute_bytes_blake3_hex(bytes);
        let size_bytes = bytes.len() as u64;
        let meta = DropMeta {
            kind: DropPayloadKind::Text,
            name: "text.txt".to_string(),
            size_bytes,
            blake3_hex: blake3_hex.clone(),
            sender_alias: config.device_alias.clone(),
        };
        let payload = bytes.to_vec();

        let (result_tx, result_rx) = std::sync::mpsc::channel();
        rt_handle.spawn(async move {
            let res = send_drop_bytes(
                endpoint,
                peer_id,
                meta,
                payload,
                config.relay_confirm_mb,
                confirm_relay,
            )
            .await;
            let _ = result_tx.send(res);
        });

        let (is_direct, gate_confirm) = result_rx
            .recv_timeout(Duration::from_secs(30))
            .map_err(|_| "发送文本超时".to_string())??;

        if let Some((size, limit)) = gate_confirm {
            return Ok(TransferOutcome::NeedsConfirm {
                size_bytes: size,
                limit_bytes: limit,
            });
        }

        let id = next_transfer_id();
        let preview = text.chars().take(120).collect::<String>();
        let peer_alias = self
            .trust_store
            .get(&peer_id.to_string())
            .map(|p| p.alias)
            .unwrap_or_else(|| peer_id.fmt_short().to_string());
        push_transfer(
            &self.shared,
            TransferRecord {
                id: id.clone(),
                direction: TransferDirection::Outgoing,
                peer_id: peer_id.to_string(),
                peer_alias,
                kind: DropPayloadKind::Text,
                name: "文本片段".to_string(),
                size_bytes,
                blake3_hex: blake3_hex.clone(),
                is_direct,
                saved_path: None,
                text_preview: Some(preview),
                status: TransferStatus::Completed,
                timestamp_ms: now_unix_ms(),
            },
        );

        Ok(TransferOutcome::Sent {
            id,
            is_direct,
            blake3_hex,
        })
    }

    pub fn send_file(
        &self,
        peer_id_or_alias: &str,
        path: &Path,
        confirm_relay: bool,
    ) -> Result<TransferOutcome, String> {
        if !path.is_file() {
            return Err("待发送文件不存在".to_string());
        }
        let (endpoint, rt_handle) = self.require_running_daemon()?;
        let peer_id = resolve_peer_id(peer_id_or_alias, Some(&self.trust_store))?;
        let config = self.config();
        let (size_bytes, blake3_hex) = compute_file_blake3_hex(path)?;
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file.bin");
        let name = sanitize_incoming_filename(raw_name);
        let meta = DropMeta {
            kind: DropPayloadKind::File,
            name: name.clone(),
            size_bytes,
            blake3_hex: blake3_hex.clone(),
            sender_alias: config.device_alias.clone(),
        };
        let file_path = path.to_path_buf();

        let (result_tx, result_rx) = std::sync::mpsc::channel();
        rt_handle.spawn(async move {
            let res = send_drop_file(
                endpoint,
                peer_id,
                meta,
                file_path,
                config.relay_confirm_mb,
                confirm_relay,
            )
            .await;
            let _ = result_tx.send(res);
        });

        let (is_direct, gate_confirm) = result_rx
            .recv_timeout(Duration::from_secs(300))
            .map_err(|_| "发送文件超时".to_string())??;

        if let Some((size, limit)) = gate_confirm {
            return Ok(TransferOutcome::NeedsConfirm {
                size_bytes: size,
                limit_bytes: limit,
            });
        }

        let id = next_transfer_id();
        let peer_alias = self
            .trust_store
            .get(&peer_id.to_string())
            .map(|p| p.alias)
            .unwrap_or_else(|| peer_id.fmt_short().to_string());
        push_transfer(
            &self.shared,
            TransferRecord {
                id: id.clone(),
                direction: TransferDirection::Outgoing,
                peer_id: peer_id.to_string(),
                peer_alias,
                kind: DropPayloadKind::File,
                name,
                size_bytes,
                blake3_hex: blake3_hex.clone(),
                is_direct,
                saved_path: Some(path.to_path_buf()),
                text_preview: None,
                status: TransferStatus::Completed,
                timestamp_ms: now_unix_ms(),
            },
        );

        Ok(TransferOutcome::Sent {
            id,
            is_direct,
            blake3_hex,
        })
    }

    pub fn probe_peer_status(&self, peer_id_or_alias: &str) -> Result<PeerStatusInfo, String> {
        let (endpoint, rt_handle) = self.require_running_daemon()?;
        let peer_id = resolve_peer_id(peer_id_or_alias, Some(&self.trust_store))?;
        let (tx, rx) = std::sync::mpsc::channel();
        rt_handle.spawn(async move {
            let res = async {
                let conn = endpoint
                    .connect(peer_id, ALPN_STATUS)
                    .await
                    .map_err(|e| format!("连接对端失败：{e}"))?;
                let (mut send, mut recv) = conn
                    .open_bi()
                    .await
                    .map_err(|e| format!("打开状态流失败：{e}"))?;
                send.write_all(b"GET")
                    .await
                    .map_err(|e| format!("发送状态探测失败：{e}"))?;
                let _ = send.finish();
                let info: PeerStatusInfo = read_json_frame(&mut recv).await?;
                Ok::<_, String>(info)
            }
            .await;
            let _ = tx.send(res);
        });
        rx.recv_timeout(Duration::from_secs(15))
            .map_err(|_| "探测对端状态超时".to_string())?
    }

    fn require_running_daemon(&self) -> Result<(Endpoint, tokio::runtime::Handle), String> {
        let guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        let Some(daemon) = &guard.daemon else {
            return Err("互联引擎尚未启动".to_string());
        };
        Ok((daemon.endpoint.clone(), daemon.rt_handle.clone()))
    }
}

impl Drop for SharedState {
    fn drop(&mut self) {
        if let Some(mut runtime) = self.daemon.take()
            && let Some(tx) = runtime.shutdown_tx.take()
        {
            let _ = tx.send(());
        }
    }
}

#[derive(Clone, Debug)]
struct DropProtocolHandler {
    trust_store: TrustStore,
    shared: Arc<Mutex<SharedState>>,
}

impl std::fmt::Debug for SharedState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedState")
            .field("state", &self.state)
            .field("transfers_len", &self.transfers.len())
            .finish()
    }
}

impl ProtocolHandler for DropProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote_id = connection.remote_id().to_string();
        let (mut send, mut recv) = connection.accept_bi().await?;

        let Some(trusted_peer) = self.trust_store.get(&remote_id) else {
            let _ = write_json_frame(
                &mut send,
                &DropAck {
                    ok: false,
                    message: "未受信任的设备，拒绝接收".to_string(),
                },
            )
            .await;
            let _ = send.finish();
            return Err(AcceptError::from_err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "未受信任的设备，拒绝接收",
            )));
        };

        let meta: DropMeta = match read_json_frame(&mut recv).await {
            Ok(m) => m,
            Err(err) => {
                let _ = write_json_frame(
                    &mut send,
                    &DropAck {
                        ok: false,
                        message: err,
                    },
                )
                .await;
                let _ = send.finish();
                return Ok(());
            }
        };

        let is_direct = connection_is_direct(&connection);
        let receive_dir = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .receive_dir
            .clone();

        let ack = match meta.kind {
            DropPayloadKind::Text => {
                handle_incoming_text(
                    &self.shared,
                    &trusted_peer.node_id,
                    &trusted_peer.alias,
                    meta,
                    is_direct,
                    &mut recv,
                )
                .await
            }
            DropPayloadKind::File => {
                handle_incoming_file(
                    &self.shared,
                    &receive_dir,
                    &trusted_peer.node_id,
                    &trusted_peer.alias,
                    meta,
                    is_direct,
                    &mut recv,
                )
                .await
            }
        };

        let _ = write_json_frame(&mut send, &ack).await;
        let _ = send.finish();
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct TunnelProtocolHandler {
    trust_store: TrustStore,
}

impl ProtocolHandler for TunnelProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let remote_id = connection.remote_id().to_string();
        let (mut send, mut recv) = connection.accept_bi().await?;

        let req: TunnelRequest = match read_json_frame(&mut recv).await {
            Ok(r) => r,
            Err(err) => {
                let _ = write_json_frame(
                    &mut send,
                    &TunnelResponse {
                        ok: false,
                        message: err,
                    },
                )
                .await;
                let _ = send.finish();
                return Ok(());
            }
        };

        let peer = self.trust_store.get(&remote_id);
        let allowed_ports = peer
            .as_ref()
            .map(|p| p.allowed_ports.as_slice())
            .unwrap_or(&[]);
        if let Err(reason) = validate_tunnel_request(peer.is_some(), req.port, allowed_ports) {
            let _ = write_json_frame(
                &mut send,
                &TunnelResponse {
                    ok: false,
                    message: reason.clone(),
                },
            )
            .await;
            let _ = send.finish();
            return Err(AcceptError::from_err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                reason,
            )));
        }

        let target_stream = match TcpStream::connect(("127.0.0.1", req.port)).await {
            Ok(stream) => stream,
            Err(err) => {
                let _ = write_json_frame(
                    &mut send,
                    &TunnelResponse {
                        ok: false,
                        message: format!("连接本机 127.0.0.1:{} 失败：{err}", req.port),
                    },
                )
                .await;
                let _ = send.finish();
                return Ok(());
            }
        };

        let _ = write_json_frame(
            &mut send,
            &TunnelResponse {
                ok: true,
                message: "隧道已建立".to_string(),
            },
        )
        .await;

        bridge_quic_and_tcp(send, recv, target_stream).await;
        Ok(())
    }
}

#[derive(Clone, Debug)]
struct StatusProtocolHandler {
    node_id: String,
    shared: Arc<Mutex<SharedState>>,
}

impl ProtocolHandler for StatusProtocolHandler {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let (mut send, mut recv) = connection.accept_bi().await?;
        let mut probe = [0u8; 3];
        let _ = recv.read(&mut probe).await;
        let alias = self
            .shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .config
            .device_alias
            .clone();
        let info = PeerStatusInfo {
            node_id: self.node_id.clone(),
            alias,
            version: env!("CARGO_PKG_VERSION").to_string(),
            timestamp_ms: now_unix_ms(),
        };
        let _ = write_json_frame(&mut send, &info).await;
        let _ = send.finish();
        Ok(())
    }
}

async fn handle_incoming_text(
    shared: &Arc<Mutex<SharedState>>,
    peer_id: &str,
    peer_alias: &str,
    meta: DropMeta,
    is_direct: bool,
    recv: &mut RecvStream,
) -> DropAck {
    if meta.size_bytes > MAX_TEXT_DROP_BYTES as u64 {
        return DropAck {
            ok: false,
            message: "文本超出接收上限".to_string(),
        };
    }
    let mut buf = vec![0u8; meta.size_bytes as usize];
    if let Err(err) = recv.read_exact(&mut buf).await {
        return DropAck {
            ok: false,
            message: format!("读取文本失败：{err}"),
        };
    }
    let actual_hash = compute_bytes_blake3_hex(&buf);
    if !actual_hash.eq_ignore_ascii_case(meta.blake3_hex.trim()) {
        return DropAck {
            ok: false,
            message: "文本 BLAKE3 校验失败".to_string(),
        };
    }
    let text = String::from_utf8_lossy(&buf).to_string();
    let preview: String = text.chars().take(120).collect();
    push_transfer(
        shared,
        TransferRecord {
            id: next_transfer_id(),
            direction: TransferDirection::Incoming,
            peer_id: peer_id.to_string(),
            peer_alias: peer_alias.to_string(),
            kind: DropPayloadKind::Text,
            name: "文本片段".to_string(),
            size_bytes: meta.size_bytes,
            blake3_hex: actual_hash,
            is_direct,
            saved_path: None,
            text_preview: Some(preview),
            status: TransferStatus::Completed,
            timestamp_ms: now_unix_ms(),
        },
    );
    DropAck {
        ok: true,
        message: "已接收文本".to_string(),
    }
}

async fn handle_incoming_file(
    shared: &Arc<Mutex<SharedState>>,
    receive_dir: &Path,
    peer_id: &str,
    peer_alias: &str,
    meta: DropMeta,
    is_direct: bool,
    recv: &mut RecvStream,
) -> DropAck {
    let safe_name = sanitize_incoming_filename(&meta.name);
    if let Err(err) = fs::create_dir_all(receive_dir) {
        return DropAck {
            ok: false,
            message: format!("创建接收目录失败：{err}"),
        };
    }
    let id = next_transfer_id();
    let part_path = receive_dir.join(format!("{safe_name}.{id}.part"));
    let final_path = unique_destination_path(receive_dir, &safe_name);

    let mut file = match File::create(&part_path) {
        Ok(f) => f,
        Err(err) => {
            return DropAck {
                ok: false,
                message: format!("创建临时接收文件失败：{err}"),
            };
        }
    };

    let mut buf = [0u8; CHUNK_SIZE_BYTES];
    let mut remaining = meta.size_bytes;
    let mut hasher = Hasher::new();
    while remaining > 0 {
        let to_read = (remaining as usize).min(buf.len());
        match recv.read(&mut buf[..to_read]).await {
            Ok(Some(0)) | Ok(None) => {
                let _ = fs::remove_file(&part_path);
                return DropAck {
                    ok: false,
                    message: "接收文件流提前中断".to_string(),
                };
            }
            Ok(Some(n)) => {
                if let Err(err) = file.write_all(&buf[..n]) {
                    let _ = fs::remove_file(&part_path);
                    return DropAck {
                        ok: false,
                        message: format!("写入临时文件失败：{err}"),
                    };
                }
                hasher.update(&buf[..n]);
                remaining -= n as u64;
            }
            Err(err) => {
                let _ = fs::remove_file(&part_path);
                return DropAck {
                    ok: false,
                    message: format!("读取文件流失败：{err}"),
                };
            }
        }
    }
    let _ = file.flush();
    drop(file);

    if let Err(err) = verify_and_commit_part_file(&part_path, &final_path, &meta.blake3_hex) {
        return DropAck {
            ok: false,
            message: err,
        };
    }

    push_transfer(
        shared,
        TransferRecord {
            id,
            direction: TransferDirection::Incoming,
            peer_id: peer_id.to_string(),
            peer_alias: peer_alias.to_string(),
            kind: DropPayloadKind::File,
            name: safe_name,
            size_bytes: meta.size_bytes,
            blake3_hex: hasher.finalize().to_hex().to_string(),
            is_direct,
            saved_path: Some(final_path),
            text_preview: None,
            status: TransferStatus::Completed,
            timestamp_ms: now_unix_ms(),
        },
    );

    DropAck {
        ok: true,
        message: "已校验并保存文件".to_string(),
    }
}

async fn send_drop_bytes(
    endpoint: Endpoint,
    peer_id: EndpointId,
    meta: DropMeta,
    payload: Vec<u8>,
    relay_confirm_mb: u64,
    confirm_relay: bool,
) -> Result<(bool, Option<(u64, u64)>), String> {
    let conn = endpoint
        .connect(peer_id, ALPN_DROP)
        .await
        .map_err(|e| format!("连接对端失败：{e}"))?;
    let is_direct = connection_is_direct(&conn);
    if !confirm_relay
        && let DropDecision::NeedsRelayConfirm {
            size_bytes,
            limit_bytes,
        } = evaluate_relay_gate(is_direct, meta.size_bytes, relay_confirm_mb)
    {
        return Ok((is_direct, Some((size_bytes, limit_bytes))));
    }

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("打开传送流失败：{e}"))?;
    write_json_frame(&mut send, &meta).await?;
    send.write_all(&payload)
        .await
        .map_err(|e| format!("发送数据失败：{e}"))?;
    let _ = send.finish();

    let ack: DropAck = read_json_frame(&mut recv).await?;
    if !ack.ok {
        return Err(ack.message);
    }
    Ok((is_direct, None))
}

async fn send_drop_file(
    endpoint: Endpoint,
    peer_id: EndpointId,
    meta: DropMeta,
    file_path: PathBuf,
    relay_confirm_mb: u64,
    confirm_relay: bool,
) -> Result<(bool, Option<(u64, u64)>), String> {
    let conn = endpoint
        .connect(peer_id, ALPN_DROP)
        .await
        .map_err(|e| format!("连接对端失败：{e}"))?;
    let is_direct = connection_is_direct(&conn);
    if !confirm_relay
        && let DropDecision::NeedsRelayConfirm {
            size_bytes,
            limit_bytes,
        } = evaluate_relay_gate(is_direct, meta.size_bytes, relay_confirm_mb)
    {
        return Ok((is_direct, Some((size_bytes, limit_bytes))));
    }

    let (mut send, mut recv) = conn
        .open_bi()
        .await
        .map_err(|e| format!("打开传送流失败：{e}"))?;
    write_json_frame(&mut send, &meta).await?;

    let (tx, mut rx) = mpsc::channel::<Result<Vec<u8>, String>>(4);
    let reader_task = tokio::task::spawn_blocking(move || {
        let mut file = match File::open(&file_path) {
            Ok(f) => f,
            Err(err) => {
                let _ = tx.blocking_send(Err(format!("打开文件失败：{err}")));
                return;
            }
        };
        let mut buf = vec![0u8; CHUNK_SIZE_BYTES];
        loop {
            match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.blocking_send(Ok(buf[..n].to_vec())).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.blocking_send(Err(format!("读取文件失败：{err}")));
                    break;
                }
            }
        }
    });

    while let Some(chunk) = rx.recv().await {
        let data = chunk?;
        send.write_all(&data)
            .await
            .map_err(|e| format!("发送文件块失败：{e}"))?;
    }
    let _ = reader_task.await;
    let _ = send.finish();

    let ack: DropAck = read_json_frame(&mut recv).await?;
    if !ack.ok {
        return Err(ack.message);
    }
    Ok((is_direct, None))
}

async fn bridge_quic_and_tcp(
    mut q_send: SendStream,
    mut q_recv: RecvStream,
    tcp: TcpStream,
) {
    let (mut t_recv, mut t_send) = tcp.into_split();
    let up = async move {
        let _ = tokio::io::copy(&mut q_recv, &mut t_send).await;
        let _ = t_send.shutdown().await;
    };
    let down = async move {
        let _ = tokio::io::copy(&mut t_recv, &mut q_send).await;
        let _ = q_send.finish();
    };
    tokio::join!(up, down);
}

pub fn run_proxy_command_tunnel(
    peer: &str,
    port: u16,
    storage: Option<Arc<ScopedStorage>>,
    custom_relay: Option<String>,
) -> Result<(), String> {
    if port == 0 {
        return Err("隧道目标端口不能为 0".to_string());
    }
    let trust_store = storage.map(TrustStore::new);
    let peer_id = resolve_peer_id(peer, trust_store.as_ref())?;
    let key_bytes = load_or_create_secret_key_bytes(true);
    let key_array: [u8; 32] = key_bytes
        .as_slice()
        .try_into()
        .map_err(|_| "节点密钥长度非法".to_string())?;

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| format!("创建隧道运行时失败：{e}"))?;

    runtime.block_on(async move {
        let endpoint = build_endpoint(key_array, custom_relay.as_deref(), Vec::new()).await?;
        let conn = endpoint
            .connect(peer_id, ALPN_TUNNEL)
            .await
            .map_err(|e| format!("连接目标设备失败：{e}"))?;
        let (mut q_send, mut q_recv) = conn
            .open_bi()
            .await
            .map_err(|e| format!("打开隧道流失败：{e}"))?;
        write_json_frame(&mut q_send, &TunnelRequest { port }).await?;
        let resp: TunnelResponse = read_json_frame(&mut q_recv).await?;
        if !resp.ok {
            endpoint.close().await;
            return Err(resp.message);
        }

        let (stdin_tx, mut stdin_rx) = mpsc::channel::<Vec<u8>>(16);
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin();
            let mut buf = [0u8; CHUNK_SIZE_BYTES];
            loop {
                match stdin.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if stdin_tx.blocking_send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });

        let up = async move {
            while let Some(chunk) = stdin_rx.recv().await {
                if q_send.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = q_send.finish();
        };

        let down = async move {
            let mut stdout = std::io::stdout();
            let mut buf = [0u8; CHUNK_SIZE_BYTES];
            loop {
                match q_recv.read(&mut buf).await {
                    Ok(Some(0)) | Ok(None) | Err(_) => break,
                    Ok(Some(n)) => {
                        if stdout.write_all(&buf[..n]).is_err() || stdout.flush().is_err() {
                            break;
                        }
                    }
                }
            }
        };

        tokio::join!(up, down);
        endpoint.close().await;
        Ok(())
    })
}

async fn build_endpoint(
    secret_bytes: [u8; 32],
    custom_relay_url: Option<&str>,
    alpns: Vec<Vec<u8>>,
) -> Result<Endpoint, String> {
    let secret_key = SecretKey::from_bytes(&secret_bytes);
    let mut builder = Endpoint::builder(presets::N0).secret_key(secret_key);
    if !alpns.is_empty() {
        builder = builder.alpns(alpns);
    }
    if let Some(raw) = custom_relay_url.map(str::trim).filter(|s| !s.is_empty()) {
        let parsed: RelayUrl = raw
            .parse()
            .map_err(|e| format!("自定义中继地址无效：{e}"))?;
        builder = builder.relay_mode(RelayMode::custom([parsed]));
    }
    builder
        .bind()
        .await
        .map_err(|e| format!("绑定 iroh 端点失败：{e}"))
}

fn connection_is_direct(conn: &Connection) -> bool {
    conn.paths().iter().any(|p| p.is_selected() && p.is_ip())
}

fn resolve_peer_id(
    peer_id_or_alias: &str,
    trust_store: Option<&TrustStore>,
) -> Result<EndpointId, String> {
    let needle = peer_id_or_alias.trim();
    if needle.is_empty() {
        return Err("目标设备标识不能为空".to_string());
    }
    if let Ok(id) = EndpointId::from_str(needle) {
        return Ok(id);
    }
    if let Some(store) = trust_store
        && let Some(peer) = store.find_by_id_or_alias(needle)
        && let Ok(id) = EndpointId::from_str(&peer.node_id)
    {
        return Ok(id);
    }
    Err(format!("无法解析目标设备标识或别名：{needle}"))
}

fn unique_destination_path(dir: &Path, safe_name: &str) -> PathBuf {
    let direct = dir.join(safe_name);
    if !direct.exists() {
        return direct;
    }
    let path = Path::new(safe_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());
    for idx in 1..10_000u32 {
        let candidate_name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem}-{idx}.{ext}"),
            _ => format!("{stem}-{idx}"),
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{safe_name}.{}", now_unix_ms()))
}

fn push_transfer(shared: &Arc<Mutex<SharedState>>, record: TransferRecord) {
    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
    guard.transfers.insert(0, record);
    guard.transfers.truncate(100);
}

fn next_transfer_id() -> String {
    let seq = NEXT_TRANSFER_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{seq}", now_unix_ms())
}
