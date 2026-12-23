use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use nookim_kernel::ScopedStorage;
use nookim_platform::{load_secret, save_secret};
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};

pub const MODULE_NAMESPACE: &str = "builtin.peer_link";
pub const TRUSTED_PEERS_STORAGE_KEY: &str = "trusted_peers_v1";
pub const SECRET_KEY_ACCOUNT: &str = "peer_link.ed25519_key";
pub const PAIRING_CODE_TTL_MS: u64 = 5 * 60 * 1000;
pub const DEFAULT_ALLOWED_TUNNEL_PORTS: &[u16] = &[22];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustedPeer {
    pub node_id: String,
    pub alias: String,
    pub trusted_at_ms: u64,
    pub allowed_ports: Vec<u16>,
}

impl TrustedPeer {
    pub fn new(node_id: impl Into<String>, alias: impl Into<String>, trusted_at_ms: u64) -> Self {
        Self {
            node_id: node_id.into(),
            alias: alias.into(),
            trusted_at_ms,
            allowed_ports: DEFAULT_ALLOWED_TUNNEL_PORTS.to_vec(),
        }
    }

    pub fn allows_port(&self, port: u16) -> bool {
        port != 0 && self.allowed_ports.contains(&port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCode {
    pub code: String,
    pub created_at_ms: u64,
    pub expires_at_ms: u64,
}

impl PairingCode {
    pub fn generate(now_ms: u64) -> Self {
        let num = rand::rng().random_range(0u32..1_000_000);
        Self {
            code: format!("{num:06}"),
            created_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(PAIRING_CODE_TTL_MS),
        }
    }

    pub fn is_expired(&self, now_ms: u64) -> bool {
        now_ms >= self.expires_at_ms
    }

    pub fn verify(&self, candidate: &str, now_ms: u64) -> bool {
        if self.is_expired(now_ms) {
            return false;
        }
        let expected = self.code.as_bytes();
        let trimmed = candidate.trim().as_bytes();
        if expected.len() != 6 || trimmed.len() != 6 {
            return false;
        }
        constant_time_eq(expected, trimmed)
    }
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff: u8 = (a.len() ^ b.len()) as u8;
    if a.len() != b.len() {
        diff |= 1;
    }
    for i in 0..max_len {
        let lhs = a.get(i).copied().unwrap_or(0);
        let rhs = b.get(i).copied().unwrap_or(0);
        diff |= lhs ^ rhs;
    }
    diff == 0
}

#[derive(Clone)]
pub struct TrustStore {
    storage: Arc<ScopedStorage>,
    lock: Arc<Mutex<()>>,
}

impl std::fmt::Debug for TrustStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TrustStore").finish()
    }
}

impl TrustStore {
    pub fn new(storage: Arc<ScopedStorage>) -> Self {
        Self {
            storage,
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn list(&self) -> Vec<TrustedPeer> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.load_locked()
    }

    pub fn get(&self, node_id: &str) -> Option<TrustedPeer> {
        let needle = node_id.trim();
        self.list().into_iter().find(|p| p.node_id == needle)
    }

    pub fn find_by_id_or_alias(&self, query: &str) -> Option<TrustedPeer> {
        let needle = query.trim();
        if needle.is_empty() {
            return None;
        }
        let peers = self.list();
        peers
            .iter()
            .find(|p| p.node_id == needle)
            .or_else(|| peers.iter().find(|p| p.alias.eq_ignore_ascii_case(needle)))
            .cloned()
    }

    pub fn is_trusted(&self, node_id: &str) -> bool {
        self.get(node_id).is_some()
    }

    pub fn upsert(&self, peer: TrustedPeer) -> Result<(), String> {
        let node_id = peer.node_id.trim().to_string();
        if node_id.is_empty() {
            return Err("节点 ID 不能为空".to_string());
        }
        let alias = if peer.alias.trim().is_empty() {
            node_id.chars().take(8).collect()
        } else {
            peer.alias.trim().to_string()
        };
        let mut allowed_ports: Vec<u16> = peer
            .allowed_ports
            .into_iter()
            .filter(|&p| p != 0)
            .collect();
        allowed_ports.sort_unstable();
        allowed_ports.dedup();
        if allowed_ports.is_empty() {
            allowed_ports = DEFAULT_ALLOWED_TUNNEL_PORTS.to_vec();
        }
        let normalized = TrustedPeer {
            node_id: node_id.clone(),
            alias,
            trusted_at_ms: peer.trusted_at_ms,
            allowed_ports,
        };

        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers = self.load_locked();
        if let Some(existing) = peers.iter_mut().find(|p| p.node_id == node_id) {
            *existing = normalized;
        } else {
            peers.push(normalized);
        }
        self.save_locked(&peers)
    }

    pub fn remove(&self, node_id: &str) -> Result<bool, String> {
        let needle = node_id.trim();
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers = self.load_locked();
        let before = peers.len();
        peers.retain(|p| p.node_id != needle);
        let removed = peers.len() != before;
        if removed {
            self.save_locked(&peers)?;
        }
        Ok(removed)
    }

    pub fn set_allowed_ports(&self, node_id: &str, ports: Vec<u16>) -> Result<bool, String> {
        let needle = node_id.trim();
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut peers = self.load_locked();
        let Some(peer) = peers.iter_mut().find(|p| p.node_id == needle) else {
            return Ok(false);
        };
        let mut cleaned: Vec<u16> = ports.into_iter().filter(|&p| p != 0).collect();
        cleaned.sort_unstable();
        cleaned.dedup();
        peer.allowed_ports = cleaned;
        self.save_locked(&peers)?;
        Ok(true)
    }

    pub fn allowed_ports_for(&self, node_id: &str) -> Option<Vec<u16>> {
        self.get(node_id).map(|p| p.allowed_ports)
    }

    pub fn clear(&self) -> Result<(), String> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        self.save_locked(&[])
    }

    fn load_locked(&self) -> Vec<TrustedPeer> {
        match self
            .storage
            .get_kv(MODULE_NAMESPACE, TRUSTED_PEERS_STORAGE_KEY)
        {
            Ok(Some(raw)) => serde_json::from_str(&raw).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn save_locked(&self, peers: &[TrustedPeer]) -> Result<(), String> {
        let encoded =
            serde_json::to_string(peers).map_err(|e| format!("序列化信任设备列表失败：{e}"))?;
        self.storage
            .put_kv(MODULE_NAMESPACE, TRUSTED_PEERS_STORAGE_KEY, &encoded)
            .map_err(|e| format!("保存信任设备列表失败：{e}"))
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn load_or_create_secret_key_with<F, G>(
    use_os_keychain: bool,
    load: F,
    save: G,
) -> Vec<u8>
where
    F: FnOnce(&str) -> Option<Vec<u8>>,
    G: FnOnce(&str, &[u8]),
{
    if use_os_keychain
        && let Some(existing) = load(SECRET_KEY_ACCOUNT)
        && existing.len() == 32
    {
        return existing;
    }

    let mut bytes = vec![0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    if use_os_keychain {
        save(SECRET_KEY_ACCOUNT, &bytes);
    }
    bytes
}

pub fn load_or_create_secret_key_bytes(use_os_keychain: bool) -> Vec<u8> {
    load_or_create_secret_key_with(
        use_os_keychain,
        |account| load_secret(account).ok().flatten(),
        |account, secret| {
            let _ = save_secret(account, secret);
        },
    )
}
