use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use blake3::Hasher;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const ALPN_DROP: &[u8] = b"nookim/drop/1";
pub const ALPN_TUNNEL: &[u8] = b"nookim/tunnel/1";
pub const ALPN_STATUS: &[u8] = b"nookim/status/1";

pub const DEFAULT_RELAY_CONFIRM_MB: u64 = 20;
pub const CHUNK_SIZE_BYTES: usize = 16 * 1024;
pub const MAX_FRAME_JSON_BYTES: usize = 1024 * 1024;
pub const MAX_TEXT_DROP_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropPayloadKind {
    Text,
    File,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropMeta {
    pub kind: DropPayloadKind,
    pub name: String,
    pub size_bytes: u64,
    pub blake3_hex: String,
    pub sender_alias: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DropAck {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelRequest {
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TunnelResponse {
    pub ok: bool,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerStatusInfo {
    pub node_id: String,
    pub alias: String,
    pub version: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DropDecision {
    Accepted,
    NeedsRelayConfirm { size_bytes: u64, limit_bytes: u64 },
    Rejected(String),
}

pub fn evaluate_relay_gate(
    is_direct: bool,
    size_bytes: u64,
    relay_confirm_mb: u64,
) -> DropDecision {
    if is_direct {
        return DropDecision::Accepted;
    }
    let limit_bytes = relay_confirm_mb.saturating_mul(1024 * 1024);
    if size_bytes > limit_bytes {
        DropDecision::NeedsRelayConfirm {
            size_bytes,
            limit_bytes,
        }
    } else {
        DropDecision::Accepted
    }
}

pub fn sanitize_incoming_filename(name: &str) -> String {
    let without_nulls: String = name
        .chars()
        .filter(|c| *c != '\0' && !c.is_control())
        .collect();
    let candidate = without_nulls
        .split(['/', '\\'])
        .filter(|seg| {
            let trimmed = seg.trim();
            !trimmed.is_empty() && trimmed != "." && trimmed != ".."
        })
        .next_back()
        .map(str::trim)
        .unwrap_or("");

    let cleaned: String = candidate
        .chars()
        .filter(|c| *c != '\0' && *c != '/' && *c != '\\' && !c.is_control())
        .collect();
    let trimmed = cleaned.trim().trim_matches(|c| c == ' ');
    let truncated: String = trimmed.chars().take(200).collect();

    if truncated.is_empty() || truncated == "." || truncated == ".." {
        "file.bin".to_string()
    } else {
        truncated
    }
}

pub fn compute_bytes_blake3_hex(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

pub fn compute_file_blake3_hex(path: &Path) -> Result<(u64, String), String> {
    let mut file = File::open(path).map_err(|e| format!("打开文件失败：{e}"))?;
    let mut hasher = Hasher::new();
    let mut buf = [0u8; CHUNK_SIZE_BYTES];
    let mut total = 0u64;

    loop {
        let n = file.read(&mut buf).map_err(|e| format!("读取文件失败：{e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }

    Ok((total, hasher.finalize().to_hex().to_string()))
}

pub fn verify_and_commit_part_file(
    part_path: &Path,
    final_path: &Path,
    expected_blake3_hex: &str,
) -> Result<(), String> {
    let expected = expected_blake3_hex.trim();
    if expected.is_empty() {
        let _ = fs::remove_file(part_path);
        return Err("缺少预期的 BLAKE3 校验值".to_string());
    }

    let (_, actual) = match compute_file_blake3_hex(part_path) {
        Ok(res) => res,
        Err(err) => {
            let _ = fs::remove_file(part_path);
            return Err(err);
        }
    };

    if !actual.eq_ignore_ascii_case(expected) {
        let _ = fs::remove_file(part_path);
        return Err(format!(
            "BLAKE3 校验不匹配（预期 {expected}，实际 {actual}）"
        ));
    }

    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("创建目标目录失败：{e}"))?;
    }

    #[cfg(target_os = "windows")]
    if final_path.exists() {
        fs::remove_file(final_path).map_err(|e| format!("替换目标文件失败：{e}"))?;
    }

    fs::rename(part_path, final_path).map_err(|e| format!("提交接收文件失败：{e}"))
}

fn sanitize_ssh_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .collect()
}

pub fn generate_ssh_proxy_snippet(
    alias: &str,
    user: Option<&str>,
    peer_id_or_alias: &str,
    port: u16,
) -> String {
    let host_alias = {
        let cleaned = sanitize_ssh_token(alias);
        if cleaned.is_empty() {
            "nookim-peer".to_string()
        } else {
            cleaned
        }
    };
    let peer = {
        let cleaned = sanitize_ssh_token(peer_id_or_alias);
        if cleaned.is_empty() {
            "peer".to_string()
        } else {
            cleaned
        }
    };
    let target_port = if port == 0 { 22 } else { port };

    let mut lines = vec![format!("Host {host_alias}")];
    if let Some(u) = user {
        let cleaned_user = sanitize_ssh_token(u);
        if !cleaned_user.is_empty() {
            lines.push(format!("    User {cleaned_user}"));
        }
    }
    lines.push(format!(
        "    ProxyCommand nookim --peer-tunnel {peer} --port {target_port}"
    ));
    lines.push("    ServerAliveInterval 30".to_string());
    lines.join("\n")
}

pub fn validate_tunnel_request(
    trusted: bool,
    port: u16,
    allowed_ports: &[u16],
) -> Result<(), String> {
    if !trusted {
        return Err("未受信任的设备，拒绝建立隧道".to_string());
    }
    if port == 0 || !allowed_ports.contains(&port) {
        return Err(format!("端口 {port} 不在允许转发的白名单内"));
    }
    Ok(())
}

pub async fn write_json_frame<W, T>(writer: &mut W, value: &T) -> Result<(), String>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(value).map_err(|e| format!("序列化协议帧失败：{e}"))?;
    if bytes.len() > MAX_FRAME_JSON_BYTES {
        return Err("协议帧超出大小上限".to_string());
    }
    let len = bytes.len() as u32;
    writer
        .write_all(&len.to_be_bytes())
        .await
        .map_err(|e| format!("写入帧长度失败：{e}"))?;
    writer
        .write_all(&bytes)
        .await
        .map_err(|e| format!("写入帧内容失败：{e}"))?;
    Ok(())
}

pub async fn read_json_frame<R, T>(reader: &mut R) -> Result<T, String>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    reader
        .read_exact(&mut len_buf)
        .await
        .map_err(|e| format!("读取帧长度失败：{e}"))?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_JSON_BYTES {
        return Err(format!("协议帧长度非法：{len}"));
    }
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .await
        .map_err(|e| format!("读取帧内容失败：{e}"))?;
    serde_json::from_slice(&payload).map_err(|e| format!("解析协议帧失败：{e}"))
}
