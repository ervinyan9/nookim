use std::time::{SystemTime, UNIX_EPOCH};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::crypto::sha256_prefix_bytes;

pub const JOIN_PHRASE_PREFIX: &str = "NKSC1:";
const KEY_LEN: usize = 32;
const EPOCH_LEN: usize = 8;
const CHAIN_ID_HEX_LEN: usize = 16;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncMember {
    pub device_id: String,
    pub device_name: String,
    pub os: String,
    pub joined_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncChainMeta {
    pub chain_id: String,
    pub epoch: u64,
    pub members: Vec<SyncMember>,
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn generate_key() -> [u8; KEY_LEN] {
    let mut key = [0u8; KEY_LEN];
    rand::rng().fill_bytes(&mut key);
    key
}

pub fn generate_device_id() -> String {
    let mut buf = [0u8; 8];
    rand::rng().fill_bytes(&mut buf);
    let mut hex = String::with_capacity(16);
    for byte in buf {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

pub fn create_chain(device_name: &str, os: &str) -> (SyncChainMeta, [u8; KEY_LEN]) {
    let key = generate_key();
    let chain_id = sha256_prefix_bytes(&key, CHAIN_ID_HEX_LEN);
    let member = SyncMember {
        device_id: generate_device_id(),
        device_name: device_name.trim().to_string(),
        os: os.trim().to_ascii_lowercase(),
        joined_at_ms: now_ms(),
    };
    let meta = SyncChainMeta {
        chain_id,
        epoch: 1,
        members: vec![member],
    };
    (meta, key)
}

pub fn encode_join_phrase(chain_id: &str, epoch: u64, key: &[u8; KEY_LEN]) -> String {
    let chain_bytes = chain_id.as_bytes();
    let mut buf = Vec::with_capacity(EPOCH_LEN + KEY_LEN + chain_bytes.len());
    buf.extend_from_slice(&epoch.to_be_bytes());
    buf.extend_from_slice(key);
    buf.extend_from_slice(chain_bytes);
    format!("{JOIN_PHRASE_PREFIX}{}", URL_SAFE_NO_PAD.encode(&buf))
}

pub fn decode_join_phrase(phrase: &str) -> Result<(String, u64, [u8; KEY_LEN]), String> {
    let trimmed = phrase.trim();
    let encoded = trimmed
        .strip_prefix(JOIN_PHRASE_PREFIX)
        .ok_or_else(|| "加入口令格式无效（缺少 NKSC1: 前缀）".to_string())?;
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|e| format!("加入口令解码失败: {e}"))?;
    if bytes.len() <= EPOCH_LEN + KEY_LEN {
        return Err("加入口令内容不完整".into());
    }
    let epoch = u64::from_be_bytes(
        bytes[..EPOCH_LEN]
            .try_into()
            .map_err(|_| "加入口令 epoch 解析失败".to_string())?,
    );
    let mut key = [0u8; KEY_LEN];
    key.copy_from_slice(&bytes[EPOCH_LEN..EPOCH_LEN + KEY_LEN]);
    let chain_id = String::from_utf8(bytes[EPOCH_LEN + KEY_LEN..].to_vec())
        .map_err(|_| "加入口令 chain_id 不是有效 UTF-8".to_string())?;
    if chain_id.trim().is_empty() {
        return Err("加入口令 chain_id 为空".into());
    }
    Ok((chain_id, epoch, key))
}

pub fn rotate_on_remove_member(meta: &mut SyncChainMeta, device_id: &str) -> Option<[u8; KEY_LEN]> {
    let pos = meta.members.iter().position(|m| m.device_id == device_id)?;
    meta.members.remove(pos);
    meta.epoch = meta.epoch.saturating_add(1);
    Some(generate_key())
}

fn secret_account(chain_id: &str) -> String {
    format!("nookim.config_sync.chain.{chain_id}")
}

pub fn save_chain_key(chain_id: &str, key: &[u8; KEY_LEN]) -> Result<(), String> {
    if chain_id.trim().is_empty() {
        return Err("同步链 ID 不能为空".into());
    }
    nookim_platform::save_secret(&secret_account(chain_id), key)
        .map_err(|e| format!("保存同步链密钥到系统密钥库失败: {e}"))
}

pub fn load_chain_key(chain_id: &str) -> Result<Option<[u8; KEY_LEN]>, String> {
    if chain_id.trim().is_empty() {
        return Err("同步链 ID 不能为空".into());
    }
    match nookim_platform::load_secret(&secret_account(chain_id))
        .map_err(|e| format!("读取系统密钥库同步链密钥失败: {e}"))?
    {
        None => Ok(None),
        Some(bytes) => {
            if bytes.len() != KEY_LEN {
                return Err("系统密钥库中的同步链密钥长度无效".into());
            }
            let mut key = [0u8; KEY_LEN];
            key.copy_from_slice(&bytes);
            Ok(Some(key))
        }
    }
}

pub fn delete_chain_key(chain_id: &str) -> Result<(), String> {
    if chain_id.trim().is_empty() {
        return Err("同步链 ID 不能为空".into());
    }
    nookim_platform::delete_secret(&secret_account(chain_id))
        .map_err(|e| format!("删除系统密钥库同步链密钥失败: {e}"))
}
