use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::crypto::{SyncEnvelope, sha256_prefix};
use crate::snapshots::write_json_atomic;

pub const MAILBOX_TIMEOUT_SECS: u64 = 6;
const MAILBOX_HASH_LEN: usize = 24;

fn mailbox_key(chain_id: &str) -> Result<String, String> {
    let trimmed = chain_id.trim();
    if trimmed.is_empty() {
        return Err("同步链 ID 不能为空".into());
    }
    Ok(sha256_prefix(trimmed, MAILBOX_HASH_LEN))
}

fn local_mailbox_file(dir: &Path, chain_id: &str) -> Result<PathBuf, String> {
    let key = mailbox_key(chain_id)?;
    Ok(dir.join(format!("{key}.envelope.json")))
}

pub fn write_local_mailbox(
    dir: &Path,
    chain_id: &str,
    env: &SyncEnvelope,
) -> Result<PathBuf, String> {
    fs::create_dir_all(dir).map_err(|e| format!("创建本地同步信箱目录失败: {e}"))?;
    let target = local_mailbox_file(dir, chain_id)?;
    write_json_atomic(&target, env)?;
    Ok(target)
}

pub fn read_local_mailbox(dir: &Path, chain_id: &str) -> Result<Option<SyncEnvelope>, String> {
    let target = local_mailbox_file(dir, chain_id)?;
    if !target.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&target).map_err(|e| format!("读取本地同步信箱失败: {e}"))?;
    let env: SyncEnvelope =
        serde_json::from_str(&text).map_err(|e| format!("解析本地同步信封失败: {e}"))?;
    Ok(Some(env))
}

fn build_http_endpoint(base_url: &str, chain_id: &str) -> Result<String, String> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if !trimmed.starts_with("http://") && !trimmed.starts_with("https://") {
        return Err("同步信箱 URL 必须以 http:// 或 https:// 开头".into());
    }
    let key = mailbox_key(chain_id)?;
    Ok(format!("{trimmed}/v1/mailbox/{key}"))
}

fn build_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(MAILBOX_TIMEOUT_SECS)))
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build()
        .into()
}

pub fn push_http_mailbox(base_url: &str, chain_id: &str, env: &SyncEnvelope) -> Result<(), String> {
    let url = build_http_endpoint(base_url, chain_id)?;
    let agent = build_agent();
    let resp = agent
        .put(&url)
        .send_json(env)
        .map_err(|e| format!("推送加密同步信箱失败: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("同步信箱返回异常状态码: {}", resp.status().as_u16()));
    }
    Ok(())
}

pub fn pull_http_mailbox(base_url: &str, chain_id: &str) -> Result<Option<SyncEnvelope>, String> {
    let url = build_http_endpoint(base_url, chain_id)?;
    let agent = build_agent();
    match agent.get(&url).call() {
        Ok(mut resp) => {
            if resp.status().as_u16() == 204 {
                return Ok(None);
            }
            let text = resp
                .body_mut()
                .read_to_string()
                .map_err(|e| format!("读取同步信箱响应失败: {e}"))?;
            if text.trim().is_empty() {
                return Ok(None);
            }
            let env: SyncEnvelope =
                serde_json::from_str(&text).map_err(|e| format!("解析远端同步信封失败: {e}"))?;
            Ok(Some(env))
        }
        Err(ureq::Error::StatusCode(404)) => Ok(None),
        Err(e) => Err(format!("拉取加密同步信箱失败: {e}")),
    }
}
