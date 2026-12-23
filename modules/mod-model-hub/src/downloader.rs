use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::manifest::part_path_for;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const RECV_BODY_TIMEOUT: Duration = Duration::from_secs(30);
const SPEED_SAMPLE_INTERVAL: Duration = Duration::from_millis(250);
const CHUNK_SIZE: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DownloadError {
    Cancelled,
    Failed(String),
}

struct SpeedTracker {
    window_start: Instant,
    window_bytes: u64,
    current_bps: u64,
}

impl SpeedTracker {
    fn new() -> Self {
        Self {
            window_start: Instant::now(),
            window_bytes: 0,
            current_bps: 0,
        }
    }

    fn record(&mut self, bytes: u64) -> Option<u64> {
        self.window_bytes += bytes;
        let elapsed = self.window_start.elapsed();
        if elapsed < SPEED_SAMPLE_INTERVAL {
            return None;
        }
        let secs = elapsed.as_secs_f64();
        let instant_bps = if secs > 0.0 {
            (self.window_bytes as f64 / secs) as u64
        } else {
            0
        };
        self.current_bps = if self.current_bps == 0 {
            instant_bps
        } else {
            ((self.current_bps as f64) * 0.65 + (instant_bps as f64) * 0.35) as u64
        };
        self.window_start = Instant::now();
        self.window_bytes = 0;
        Some(self.current_bps)
    }

    fn current_bps(&self) -> u64 {
        self.current_bps
    }
}

fn parse_content_range_total(header_val: &str) -> Option<u64> {
    let (_, total_part) = header_val.trim().rsplit_once('/')?;
    let total_part = total_part.trim();
    if total_part == "*" {
        return None;
    }
    total_part.parse::<u64>().ok()
}

fn header_u64(resp: &ureq::http::Response<ureq::Body>, name: &str) -> Option<u64> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn header_str<'a>(resp: &'a ureq::http::Response<ureq::Body>, name: &str) -> Option<&'a str> {
    resp.headers().get(name).and_then(|v| v.to_str().ok())
}

pub(crate) fn compute_file_sha256_hex(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("打开待校验文件失败：{e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; CHUNK_SIZE];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("读取待校验文件失败：{e}")),
        }
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    Ok(hex)
}

fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let actual = compute_file_sha256_hex(path)?;
    let expected = expected_hex.trim().to_ascii_lowercase();
    if actual != expected {
        return Err(format!(
            "SHA256 校验失败：期望 {expected}，实际 {actual}"
        ));
    }
    Ok(())
}

fn rename_atomic(part_path: &Path, target_path: &Path) -> Result<(), String> {
    #[cfg(windows)]
    if target_path.exists() {
        let _ = fs::remove_file(target_path);
    }
    fs::rename(part_path, target_path).map_err(|e| format!("保存模型文件失败：{e}"))
}

pub(crate) fn download_file_resumable(
    url: &str,
    target_path: &Path,
    expected_sha256: Option<&str>,
    expected_size_bytes: u64,
    cancel_flag: &AtomicBool,
    on_progress: &mut dyn FnMut(u64, u64, u64),
    on_verifying: &mut dyn FnMut(),
) -> Result<(), DownloadError> {
    if cancel_flag.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }

    if let Some(parent) = target_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| DownloadError::Failed(format!("创建模型目录失败：{e}")))?;
    }

    let part_path = part_path_for(target_path);
    let existing_offset = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);

    let config = ureq::Agent::config_builder()
        .timeout_global(None)
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_recv_body(Some(RECV_BODY_TIMEOUT))
        .http_status_as_error(false)
        .max_redirects(10)
        .tls_config(
            ureq::tls::TlsConfig::builder()
                .provider(ureq::tls::TlsProvider::NativeTls)
                .build(),
        )
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let mut req = agent.get(url);
    if existing_offset > 0 {
        req = req.header("Range", format!("bytes={existing_offset}-"));
    }

    let mut resp = req
        .call()
        .map_err(|e| DownloadError::Failed(format!("下载请求失败：{e}")))?;

    let status = resp.status().as_u16();
    let mut skip_body = false;
    let (mut downloaded, total, mut file) = match status {
        206 => {
            let content_range_total = header_str(&resp, "content-range")
                .and_then(parse_content_range_total);
            let content_len = header_u64(&resp, "content-length");
            let total = content_range_total
                .or_else(|| content_len.map(|len| existing_offset.saturating_add(len)))
                .unwrap_or(expected_size_bytes);
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&part_path)
                .map_err(|e| DownloadError::Failed(format!("打开断点文件失败：{e}")))?;
            (existing_offset, total, Some(file))
        }
        200 => {
            let total = header_u64(&resp, "content-length").unwrap_or(expected_size_bytes);
            let file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&part_path)
                .map_err(|e| DownloadError::Failed(format!("创建临时文件失败：{e}")))?;
            (0, total, Some(file))
        }
        416 if existing_offset > 0 && part_path.exists() => {
            skip_body = true;
            let total = header_str(&resp, "content-range")
                .and_then(parse_content_range_total)
                .unwrap_or(existing_offset.max(expected_size_bytes));
            (existing_offset, total, None)
        }
        416 => {
            return Err(DownloadError::Failed(
                "服务端返回 416，但本地无可用断点文件".to_string(),
            ));
        }
        code => {
            return Err(DownloadError::Failed(format!("下载失败：HTTP {code}")));
        }
    };

    on_progress(downloaded, total.max(downloaded), 0);

    if !skip_body {
        let mut writer = file
            .take()
            .ok_or_else(|| DownloadError::Failed("未能打开写入文件句柄".to_string()))?;
        let mut reader = resp.body_mut().as_reader();
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut tracker = SpeedTracker::new();

        loop {
            if cancel_flag.load(Ordering::Relaxed) {
                let _ = writer.flush();
                return Err(DownloadError::Cancelled);
            }
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    writer
                        .write_all(&buf[..n])
                        .map_err(|e| DownloadError::Failed(format!("写入临时文件失败：{e}")))?;
                    downloaded = downloaded.saturating_add(n as u64);
                    if let Some(speed_bps) = tracker.record(n as u64) {
                        on_progress(downloaded, total.max(downloaded), speed_bps);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    let _ = writer.flush();
                    return Err(DownloadError::Failed(format!("读取下载流失败：{e}")));
                }
            }
        }

        writer
            .flush()
            .map_err(|e| DownloadError::Failed(format!("刷盘临时文件失败：{e}")))?;
        drop(writer);
        on_progress(downloaded, total.max(downloaded), tracker.current_bps());
    }

    if cancel_flag.load(Ordering::Relaxed) {
        return Err(DownloadError::Cancelled);
    }

    if let Some(expected_sha) = expected_sha256 {
        on_verifying();
        if let Err(err) = verify_file_sha256(&part_path, expected_sha) {
            let _ = fs::remove_file(&part_path);
            return Err(DownloadError::Failed(err));
        }
    }

    rename_atomic(&part_path, target_path).map_err(DownloadError::Failed)?;
    Ok(())
}
