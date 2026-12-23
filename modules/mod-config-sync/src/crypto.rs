use base64::{Engine as _, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    ChaCha20Poly1305, Nonce,
    aead::{Aead, KeyInit, Payload},
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const ENVELOPE_VERSION: u8 = 1;
const NONCE_LEN: usize = 12;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncEnvelope {
    pub version: u8,
    pub chain_id: String,
    pub epoch: u64,
    pub nonce_b64: String,
    pub ciphertext_b64: String,
}

pub fn sha256_prefix(input: &str, hex_len: usize) -> String {
    sha256_prefix_bytes(input.as_bytes(), hex_len)
}

pub fn sha256_prefix_bytes(input: &[u8], hex_len: usize) -> String {
    let digest = Sha256::digest(input);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex.truncate(hex_len.min(hex.len()));
    hex
}

fn envelope_aad(chain_id: &str, epoch: u64) -> Vec<u8> {
    format!("{chain_id}:{epoch}").into_bytes()
}

pub fn encrypt_envelope(
    key: &[u8; 32],
    chain_id: &str,
    epoch: u64,
    plaintext: &[u8],
) -> Result<SyncEnvelope, String> {
    if chain_id.trim().is_empty() {
        return Err("同步链 ID 不能为空".into());
    }
    let cipher = ChaCha20Poly1305::new(key.into());
    let mut nonce_bytes = [0u8; NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let aad = envelope_aad(chain_id, epoch);

    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext,
                aad: &aad,
            },
        )
        .map_err(|_| "同步信封加密失败".to_string())?;

    Ok(SyncEnvelope {
        version: ENVELOPE_VERSION,
        chain_id: chain_id.to_string(),
        epoch,
        nonce_b64: STANDARD.encode(nonce_bytes),
        ciphertext_b64: STANDARD.encode(ciphertext),
    })
}

pub fn decrypt_envelope(key: &[u8; 32], env: &SyncEnvelope) -> Result<Vec<u8>, String> {
    if env.version != ENVELOPE_VERSION {
        return Err(format!("不支持的同步信封版本: {}", env.version));
    }
    if env.chain_id.trim().is_empty() {
        return Err("同步信封缺少链 ID".into());
    }
    let nonce_bytes = STANDARD
        .decode(&env.nonce_b64)
        .map_err(|e| format!("信封 nonce 解码失败: {e}"))?;
    if nonce_bytes.len() != NONCE_LEN {
        return Err("信封 nonce 长度无效".into());
    }
    let ciphertext = STANDARD
        .decode(&env.ciphertext_b64)
        .map_err(|e| format!("信封密文解码失败: {e}"))?;

    let cipher = ChaCha20Poly1305::new(key.into());
    let nonce = Nonce::from_slice(&nonce_bytes);
    let aad = envelope_aad(&env.chain_id, env.epoch);

    cipher
        .decrypt(
            nonce,
            Payload {
                msg: &ciphertext,
                aad: &aad,
            },
        )
        .map_err(|_| "同步信封解密失败（密钥不匹配或内容被篡改）".to_string())
}
