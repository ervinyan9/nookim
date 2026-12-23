pub mod manifest;
mod downloader;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::downloader::{DownloadError, download_file_resumable};
use crate::manifest::{asset_files, resolve_download_url, source_label_for};

const CANCELLED_MESSAGE: &str = "已取消下载，下次可断点续传";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModelAssetId {
    PpOcrV5Mobile,
    HyMt3Q4Km,
    HyMt2Light2Bit,
}

impl ModelAssetId {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::PpOcrV5Mobile => "PP-OCRv5 mobile 识别模型",
            Self::HyMt3Q4Km => "Hy-MT3-1.8B Q4_K_M 翻译模型",
            Self::HyMt2Light2Bit => "Hy-MT2-1.8B 2bit 轻量翻译模型",
        }
    }

    pub fn size_label(self) -> &'static str {
        match self {
            Self::PpOcrV5Mobile => "21 MB",
            Self::HyMt3Q4Km => "1.29 GB",
            Self::HyMt2Light2Bit => "573 MB",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelMirror {
    ModelScope,
    HuggingFace,
    Custom,
}

impl ModelMirror {
    pub fn from_config(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "huggingface" | "hf" => Self::HuggingFace,
            "custom" => Self::Custom,
            _ => Self::ModelScope,
        }
    }

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::ModelScope => "modelscope",
            Self::HuggingFace => "huggingface",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ModelScope => "ModelScope（国内加速）",
            Self::HuggingFace => "Hugging Face 官方源",
            Self::Custom => "自定义镜像源",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadProgress {
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub source_label: String,
}

impl DownloadProgress {
    pub fn fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.downloaded_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AssetStatus {
    NotDownloaded,
    Downloading(DownloadProgress),
    Verifying,
    Ready,
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct OcrModelPaths {
    pub det: PathBuf,
    pub rec: PathBuf,
    pub cls: PathBuf,
}

struct Inner {
    models_dir: PathBuf,
    runtime_dir: PathBuf,
    mirror: RwLock<(ModelMirror, Option<String>)>,
    statuses: Arc<Mutex<HashMap<ModelAssetId, AssetStatus>>>,
    cancel_flags: Mutex<HashMap<ModelAssetId, Arc<AtomicBool>>>,
    active_downloads: Mutex<HashSet<ModelAssetId>>,
}

struct ActiveDownloadGuard {
    inner: Arc<Inner>,
    id: ModelAssetId,
}

impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        if let Ok(mut active) = self.inner.active_downloads.lock() {
            active.remove(&self.id);
        }
        if let Ok(mut flags) = self.inner.cancel_flags.lock() {
            flags.remove(&self.id);
        }
    }
}

#[derive(Clone)]
pub struct ModelHubHandle {
    inner: Arc<Inner>,
}

impl ModelHubHandle {
    pub fn new(models_dir: PathBuf, runtime_dir: PathBuf) -> Self {
        Self {
            inner: Arc::new(Inner {
                models_dir,
                runtime_dir,
                mirror: RwLock::new((ModelMirror::ModelScope, None)),
                statuses: Arc::new(Mutex::new(HashMap::new())),
                cancel_flags: Mutex::new(HashMap::new()),
                active_downloads: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn models_dir(&self) -> &Path {
        &self.inner.models_dir
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.inner.runtime_dir
    }

    pub fn set_mirror(&self, mirror: ModelMirror, custom_base_url: Option<String>) {
        let normalized = custom_base_url.and_then(|s| {
            let trimmed = s.trim().to_string();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            }
        });
        if let Ok(mut guard) = self.inner.mirror.write() {
            *guard = (mirror, normalized);
        }
    }

    pub fn current_mirror(&self) -> (ModelMirror, Option<String>) {
        self.inner
            .mirror
            .read()
            .map(|g| g.clone())
            .unwrap_or((ModelMirror::ModelScope, None))
    }

    pub fn asset_status(&self, id: ModelAssetId) -> AssetStatus {
        let cached = self
            .inner
            .statuses
            .lock()
            .ok()
            .and_then(|m| m.get(&id).cloned());
        if matches!(
            cached,
            Some(AssetStatus::Downloading(_)) | Some(AssetStatus::Verifying)
        ) {
            return cached.unwrap();
        }
        if all_asset_files_ready(&self.inner.models_dir, id) {
            if let Ok(mut m) = self.inner.statuses.lock() {
                m.insert(id, AssetStatus::Ready);
            }
            return AssetStatus::Ready;
        }
        if let Some(AssetStatus::Failed(msg)) = cached {
            return AssetStatus::Failed(msg);
        }
        AssetStatus::NotDownloaded
    }

    pub fn start_download_async(&self, id: ModelAssetId) {
        if all_asset_files_ready(&self.inner.models_dir, id) {
            set_status(&self.inner.statuses, id, AssetStatus::Ready);
            return;
        }

        let cancel_flag = match register_active_download(&self.inner, id) {
            Some(flag) => flag,
            None => return,
        };

        let (mirror, custom_base) = self.current_mirror();
        let initial_total: u64 = asset_files(id).iter().map(|f| f.expected_size_bytes).sum();
        let initial_downloaded: u64 = asset_files(id)
            .iter()
            .map(|f| {
                let target = f.target_path(&self.inner.models_dir);
                if is_non_empty_file(&target) {
                    file_size(&target)
                } else {
                    file_size(&f.part_path(&self.inner.models_dir))
                }
            })
            .sum();
        set_status(
            &self.inner.statuses,
            id,
            AssetStatus::Downloading(DownloadProgress {
                downloaded_bytes: initial_downloaded,
                total_bytes: initial_total.max(initial_downloaded),
                speed_bps: 0,
                source_label: source_label_for(mirror, custom_base.as_deref()),
            }),
        );

        let inner = Arc::clone(&self.inner);
        let _ = std::thread::Builder::new()
            .name(format!("model-hub-{id:?}"))
            .spawn(move || {
                let _guard = ActiveDownloadGuard {
                    inner: Arc::clone(&inner),
                    id,
                };
                let _ = download_asset_blocking(&inner, id, &cancel_flag);
            });
    }

    pub fn cancel_download(&self, id: ModelAssetId) {
        if let Ok(flags) = self.inner.cancel_flags.lock()
            && let Some(flag) = flags.get(&id)
        {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn delete_asset(&self, id: ModelAssetId) -> Result<(), String> {
        self.cancel_download(id);
        let mut first_err: Option<String> = None;
        let mut subdirs = HashSet::new();

        for spec in asset_files(id) {
            let target = spec.target_path(&self.inner.models_dir);
            let part = spec.part_path(&self.inner.models_dir);
            if let Some(parent) = target.parent() {
                subdirs.insert(parent.to_path_buf());
            }
            for path in [target, part] {
                if let Err(err) = fs::remove_file(&path)
                    && err.kind() != io::ErrorKind::NotFound
                    && first_err.is_none()
                {
                    first_err = Some(format!("删除模型文件失败 ({})：{err}", path.display()));
                }
            }
        }

        for dir in subdirs {
            let _ = fs::remove_dir(dir);
        }

        if let Some(err) = first_err {
            return Err(err);
        }
        set_status(&self.inner.statuses, id, AssetStatus::NotDownloaded);
        Ok(())
    }

    pub fn ensure_downloaded(&self, id: ModelAssetId) -> Result<(), String> {
        if all_asset_files_ready(&self.inner.models_dir, id) {
            set_status(&self.inner.statuses, id, AssetStatus::Ready);
            return Ok(());
        }

        loop {
            if let Some(cancel_flag) = register_active_download(&self.inner, id) {
                let _guard = ActiveDownloadGuard {
                    inner: Arc::clone(&self.inner),
                    id,
                };
                return download_asset_blocking(&self.inner, id, &cancel_flag);
            }

            std::thread::sleep(Duration::from_millis(50));
            match self.asset_status(id) {
                AssetStatus::Ready => return Ok(()),
                AssetStatus::Downloading(_) | AssetStatus::Verifying => continue,
                AssetStatus::Failed(msg) => return Err(msg),
                AssetStatus::NotDownloaded => continue,
            }
        }
    }

    pub fn ocr_model_paths(&self) -> Option<OcrModelPaths> {
        let files = asset_files(ModelAssetId::PpOcrV5Mobile);
        if files.len() != 3 {
            return None;
        }
        let det = files[0].target_path(&self.inner.models_dir);
        let rec = files[1].target_path(&self.inner.models_dir);
        let cls = files[2].target_path(&self.inner.models_dir);
        if is_non_empty_file(&det) && is_non_empty_file(&rec) && is_non_empty_file(&cls) {
            Some(OcrModelPaths { det, rec, cls })
        } else {
            None
        }
    }

    pub fn translate_model_path(&self, id: ModelAssetId) -> Option<PathBuf> {
        match id {
            ModelAssetId::HyMt3Q4Km | ModelAssetId::HyMt2Light2Bit => {
                let spec = asset_files(id).first()?;
                let path = spec.target_path(&self.inner.models_dir);
                if is_non_empty_file(&path) {
                    Some(path)
                } else {
                    None
                }
            }
            ModelAssetId::PpOcrV5Mobile => None,
        }
    }

    pub fn find_llama_server(&self) -> Option<PathBuf> {
        let bin_name = llama_server_bin_name();
        let runtime_candidate = self.inner.runtime_dir.join(bin_name);
        if is_existing_file(&runtime_candidate) {
            return Some(runtime_candidate);
        }

        if let Some(path_os) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_os) {
                let candidate = dir.join(bin_name);
                if is_existing_file(&candidate) {
                    return Some(candidate);
                }
            }
        }

        #[cfg(not(windows))]
        for candidate in [
            "/opt/homebrew/bin/llama-server",
            "/usr/local/bin/llama-server",
        ] {
            let path = Path::new(candidate);
            if is_existing_file(path) {
                return Some(path.to_path_buf());
            }
        }

        None
    }

    pub fn find_onnxruntime_dylib(&self) -> Option<PathBuf> {
        if let Some(env_path) = std::env::var_os("ORT_DYLIB_PATH")
            && !env_path.is_empty()
        {
            let path = PathBuf::from(env_path);
            if is_existing_file(&path) {
                return Some(path);
            }
        }

        let runtime_candidate = self.inner.runtime_dir.join(ort_dylib_name());
        if is_existing_file(&runtime_candidate) {
            return Some(runtime_candidate);
        }

        #[cfg(target_os = "macos")]
        for candidate in [
            "/opt/homebrew/lib/libonnxruntime.dylib",
            "/usr/local/lib/libonnxruntime.dylib",
        ] {
            let path = Path::new(candidate);
            if is_existing_file(path) {
                return Some(path.to_path_buf());
            }
        }

        None
    }
}

fn register_active_download(inner: &Inner, id: ModelAssetId) -> Option<Arc<AtomicBool>> {
    let mut active = inner.active_downloads.lock().ok()?;
    if !active.insert(id) {
        return None;
    }
    let flag = Arc::new(AtomicBool::new(false));
    if let Ok(mut flags) = inner.cancel_flags.lock() {
        flags.insert(id, Arc::clone(&flag));
    }
    Some(flag)
}

fn download_asset_blocking(
    inner: &Inner,
    id: ModelAssetId,
    cancel_flag: &AtomicBool,
) -> Result<(), String> {
    let (mirror, custom_base) = inner
        .mirror
        .read()
        .map(|g| g.clone())
        .unwrap_or((ModelMirror::ModelScope, None));
    let source_label = source_label_for(mirror, custom_base.as_deref());
    let files = asset_files(id);

    let mut per_file_totals: Vec<u64> = files
        .iter()
        .map(|spec| {
            let target = spec.target_path(&inner.models_dir);
            if is_non_empty_file(&target) {
                file_size(&target)
            } else {
                spec.expected_size_bytes
            }
        })
        .collect();
    let mut completed_bytes: u64 = 0;

    for (idx, spec) in files.iter().enumerate() {
        if cancel_flag.load(Ordering::Relaxed) {
            let msg = CANCELLED_MESSAGE.to_string();
            set_status(&inner.statuses, id, AssetStatus::Failed(msg.clone()));
            return Err(msg);
        }

        let target = spec.target_path(&inner.models_dir);
        if is_non_empty_file(&target) {
            let size = file_size(&target);
            per_file_totals[idx] = size;
            completed_bytes = completed_bytes.saturating_add(size);
            continue;
        }

        let url = resolve_download_url(spec, mirror, custom_base.as_deref());
        let other_total: u64 = per_file_totals
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != idx)
            .map(|(_, &sz)| sz)
            .sum();

        let statuses = &inner.statuses;
        let label = &source_label;
        let mut on_progress = |file_downloaded: u64, file_total: u64, speed_bps: u64| {
            let total = other_total.saturating_add(file_total.max(file_downloaded));
            let downloaded = completed_bytes.saturating_add(file_downloaded);
            set_status(
                statuses,
                id,
                AssetStatus::Downloading(DownloadProgress {
                    downloaded_bytes: downloaded,
                    total_bytes: total.max(downloaded),
                    speed_bps,
                    source_label: label.clone(),
                }),
            );
        };
        let mut on_verifying = || {
            set_status(statuses, id, AssetStatus::Verifying);
        };

        match download_file_resumable(
            &url,
            &target,
            spec.expected_sha256,
            spec.expected_size_bytes,
            cancel_flag,
            &mut on_progress,
            &mut on_verifying,
        ) {
            Ok(()) => {
                let size = file_size(&target);
                per_file_totals[idx] = size;
                completed_bytes = completed_bytes.saturating_add(size);
            }
            Err(DownloadError::Cancelled) => {
                let msg = CANCELLED_MESSAGE.to_string();
                set_status(&inner.statuses, id, AssetStatus::Failed(msg.clone()));
                return Err(msg);
            }
            Err(DownloadError::Failed(msg)) => {
                set_status(&inner.statuses, id, AssetStatus::Failed(msg.clone()));
                return Err(msg);
            }
        }
    }

    set_status(&inner.statuses, id, AssetStatus::Ready);
    Ok(())
}

fn set_status(
    statuses: &Mutex<HashMap<ModelAssetId, AssetStatus>>,
    id: ModelAssetId,
    status: AssetStatus,
) {
    if let Ok(mut map) = statuses.lock() {
        map.insert(id, status);
    }
}

fn all_asset_files_ready(models_dir: &Path, id: ModelAssetId) -> bool {
    asset_files(id)
        .iter()
        .all(|spec| is_non_empty_file(&spec.target_path(models_dir)))
}

fn is_non_empty_file(path: &Path) -> bool {
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() > 0)
        .unwrap_or(false)
}

fn is_existing_file(path: &Path) -> bool {
    fs::metadata(path).map(|m| m.is_file()).unwrap_or(false)
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

#[cfg(windows)]
fn llama_server_bin_name() -> &'static str {
    "llama-server.exe"
}

#[cfg(not(windows))]
fn llama_server_bin_name() -> &'static str {
    "llama-server"
}

#[cfg(windows)]
fn ort_dylib_name() -> &'static str {
    "onnxruntime.dll"
}

#[cfg(target_os = "macos")]
fn ort_dylib_name() -> &'static str {
    "libonnxruntime.dylib"
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn ort_dylib_name() -> &'static str {
    "libonnxruntime.so"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicU64;

    use sha2::{Digest, Sha256};

    use crate::manifest::part_path_for;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "nookim-model-hub-test-{prefix}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let digest = Sha256::digest(bytes);
        digest.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn read_http_request(stream: &mut std::net::TcpStream) -> String {
        let mut buf = [0u8; 4096];
        let mut req = Vec::new();
        loop {
            let n = stream.read(&mut buf).unwrap();
            if n == 0 {
                break;
            }
            req.extend_from_slice(&buf[..n]);
            if req.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
        }
        String::from_utf8_lossy(&req).to_string()
    }

    fn parse_range_start(request: &str) -> Option<usize> {
        for line in request.lines() {
            if let Some((k, v)) = line.split_once(':')
                && k.trim().eq_ignore_ascii_case("range")
                && let Some(rest) = v.trim().strip_prefix("bytes=")
                && let Some((start, _)) = rest.split_once('-')
            {
                return start.trim().parse::<usize>().ok();
            }
        }
        None
    }

    #[test]
    fn mirror_url_resolution_covers_all_modes() {
        let ocr = asset_files(ModelAssetId::PpOcrV5Mobile);
        assert_eq!(ocr.len(), 3);
        assert_eq!(
            resolve_download_url(&ocr[0], ModelMirror::ModelScope, None),
            "https://modelscope.cn/models/RapidAI/RapidOCR/resolve/master/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx"
        );
        assert_eq!(
            resolve_download_url(&ocr[0], ModelMirror::HuggingFace, None),
            "https://huggingface.co/RapidAI/RapidOCR/resolve/main/onnx/PP-OCRv5/det/ch_PP-OCRv5_det_mobile.onnx"
        );
        assert_eq!(
            resolve_download_url(&ocr[0], ModelMirror::Custom, Some("https://mirror.example/models/")),
            "https://mirror.example/models/ppocrv5/det_mobile.onnx"
        );
        assert_eq!(
            resolve_download_url(&ocr[0], ModelMirror::Custom, Some("   ")),
            ocr[0].modelscope_url
        );
        assert_eq!(
            resolve_download_url(&ocr[0], ModelMirror::Custom, None),
            ocr[0].modelscope_url
        );

        let hymt3 = asset_files(ModelAssetId::HyMt3Q4Km);
        assert_eq!(hymt3.len(), 1);
        assert_eq!(
            hymt3[0].expected_sha256,
            Some("bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942")
        );
        assert_eq!(hymt3[0].expected_size_bytes, 1_348_432_160);
        assert_eq!(
            resolve_download_url(&hymt3[0], ModelMirror::Custom, Some("http://127.0.0.1:8080")),
            "http://127.0.0.1:8080/hymt3/Hy-MT3-1.8B-Q4_K_M.gguf"
        );

        let hymt2 = asset_files(ModelAssetId::HyMt2Light2Bit);
        assert_eq!(hymt2.len(), 1);
        assert_eq!(hymt2[0].expected_size_bytes, 600_500_000);
    }

    #[test]
    fn http_206_range_resume_appends_and_verifies() {
        let payload: Vec<u8> = (0..1024).map(|i| (i % 251) as u8).collect();
        let expected_hash = sha256_hex(&payload);
        let partial_len = 300usize;

        let dir = TempDir::new("range-206");
        let target = dir.path().join("model.gguf");
        let part = part_path_for(&target);
        fs::write(&part, &payload[..partial_len]).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_http_request(&mut stream);
            let start = parse_range_start(&req).expect("expected Range header");
            assert_eq!(start, partial_len);
            let body = &server_payload[start..];
            let end = server_payload.len() - 1;
            let header = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_payload.len(),
                body.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(body).unwrap();
        });

        let cancel = AtomicBool::new(false);
        let mut saw_verifying = false;
        let mut last_progress = (0u64, 0u64);
        let res = download_file_resumable(
            &format!("http://{addr}/model.gguf"),
            &target,
            Some(&expected_hash),
            payload.len() as u64,
            &cancel,
            &mut |down, total, _| last_progress = (down, total),
            &mut || saw_verifying = true,
        );
        handle.join().unwrap();

        assert_eq!(res, Ok(()));
        assert!(saw_verifying);
        assert_eq!(last_progress, (payload.len() as u64, payload.len() as u64));
        assert!(!part.exists());
        assert_eq!(fs::read(&target).unwrap(), payload);
    }

    #[test]
    fn http_200_fallback_truncates_stale_part() {
        let payload = b"fresh-full-payload-after-200-fallback".to_vec();
        let dir = TempDir::new("fallback-200");
        let target = dir.path().join("model.onnx");
        let part = part_path_for(&target);
        fs::write(&part, b"stale-garbage-longer-than-nothing").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_http_request(&mut stream);
            assert!(parse_range_start(&req).is_some());
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_payload.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&server_payload).unwrap();
        });

        let cancel = AtomicBool::new(false);
        let res = download_file_resumable(
            &format!("http://{addr}/model.onnx"),
            &target,
            None,
            0,
            &cancel,
            &mut |_, _, _| {},
            &mut || {},
        );
        handle.join().unwrap();

        assert_eq!(res, Ok(()));
        assert!(!part.exists());
        assert_eq!(fs::read(&target).unwrap(), payload);
    }

    #[test]
    fn http_416_verifies_existing_part_and_renames() {
        let payload = b"already-completely-downloaded-bytes".to_vec();
        let hash = sha256_hex(&payload);
        let dir = TempDir::new("status-416");
        let target = dir.path().join("complete.gguf");
        let part = part_path_for(&target);
        fs::write(&part, &payload).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let len = payload.len();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            let header = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{len}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(header.as_bytes()).unwrap();
        });

        let cancel = AtomicBool::new(false);
        let res = download_file_resumable(
            &format!("http://{addr}/complete.gguf"),
            &target,
            Some(&hash),
            len as u64,
            &cancel,
            &mut |_, _, _| {},
            &mut || {},
        );
        handle.join().unwrap();

        assert_eq!(res, Ok(()));
        assert!(!part.exists());
        assert_eq!(fs::read(&target).unwrap(), payload);
    }

    #[test]
    fn sha256_mismatch_removes_part_file() {
        let payload = b"corrupted-model-content".to_vec();
        let dir = TempDir::new("sha-mismatch");
        let target = dir.path().join("bad.gguf");
        let part = part_path_for(&target);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_payload.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&server_payload).unwrap();
        });

        let cancel = AtomicBool::new(false);
        let res = download_file_resumable(
            &format!("http://{addr}/bad.gguf"),
            &target,
            Some("0000000000000000000000000000000000000000000000000000000000000000"),
            payload.len() as u64,
            &cancel,
            &mut |_, _, _| {},
            &mut || {},
        );
        handle.join().unwrap();

        match res {
            Err(DownloadError::Failed(msg)) => assert!(msg.contains("SHA256")),
            other => panic!("expected SHA256 failure, got {other:?}"),
        }
        assert!(!part.exists());
        assert!(!target.exists());
    }

    #[test]
    fn cancel_preserves_part_file_for_resume() {
        let chunk = vec![b'A'; 4096];
        let dir = TempDir::new("cancel-keeps-part");
        let target = dir.path().join("chunked.gguf");
        let part = part_path_for(&target);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_chunk = chunk.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_chunk.len() * 3
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&server_chunk);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(320));
            let _ = stream.write_all(&server_chunk);
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(320));
            let _ = stream.write_all(&server_chunk);
        });

        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_cb = Arc::clone(&cancel);
        let res = download_file_resumable(
            &format!("http://{addr}/chunked.gguf"),
            &target,
            None,
            (chunk.len() * 3) as u64,
            &cancel,
            &mut |down, _, _| {
                if down >= (chunk.len() * 2) as u64 {
                    cancel_cb.store(true, Ordering::Relaxed);
                }
            },
            &mut || {},
        );
        let _ = handle.join();
        assert_eq!(res, Err(DownloadError::Cancelled));
        assert!(!target.exists());
        let partial = fs::read(&part).unwrap();
        assert_eq!(partial.len(), chunk.len() * 2);
        assert!(partial.iter().all(|&b| b == b'A'));
    }

    #[test]
    fn readiness_paths_delete_and_runtime_lookup() {
        let models = TempDir::new("models");
        let runtime = TempDir::new("runtime");
        let hub = ModelHubHandle::new(models.path().to_path_buf(), runtime.path().to_path_buf());

        assert_eq!(hub.current_mirror(), (ModelMirror::ModelScope, None));
        hub.set_mirror(ModelMirror::Custom, Some("  https://example.com  ".into()));
        assert_eq!(
            hub.current_mirror(),
            (ModelMirror::Custom, Some("https://example.com".into()))
        );
        hub.set_mirror(ModelMirror::Custom, Some("   ".into()));
        assert_eq!(hub.current_mirror(), (ModelMirror::Custom, None));

        assert_eq!(hub.asset_status(ModelAssetId::PpOcrV5Mobile), AssetStatus::NotDownloaded);
        assert!(hub.ocr_model_paths().is_none());
        assert!(hub.translate_model_path(ModelAssetId::PpOcrV5Mobile).is_none());
        assert!(hub.translate_model_path(ModelAssetId::HyMt3Q4Km).is_none());

        for spec in asset_files(ModelAssetId::PpOcrV5Mobile) {
            let p = spec.target_path(models.path());
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"onnx").unwrap();
        }
        assert_eq!(hub.asset_status(ModelAssetId::PpOcrV5Mobile), AssetStatus::Ready);
        let ocr_paths = hub.ocr_model_paths().expect("ocr paths should be ready");
        assert!(ocr_paths.det.ends_with("ppocrv5/det_mobile.onnx"));
        assert!(ocr_paths.rec.ends_with("ppocrv5/rec_mobile.onnx"));
        assert!(ocr_paths.cls.ends_with("ppocrv5/cls_mobile.onnx"));

        let empty_spec = &asset_files(ModelAssetId::HyMt2Light2Bit)[0];
        let empty_path = empty_spec.target_path(models.path());
        fs::create_dir_all(empty_path.parent().unwrap()).unwrap();
        fs::write(&empty_path, b"").unwrap();
        assert_eq!(hub.asset_status(ModelAssetId::HyMt2Light2Bit), AssetStatus::NotDownloaded);
        assert!(hub.translate_model_path(ModelAssetId::HyMt2Light2Bit).is_none());

        fs::write(&empty_path, b"gguf-bytes").unwrap();
        fs::write(empty_spec.part_path(models.path()), b"partial").unwrap();
        assert_eq!(hub.asset_status(ModelAssetId::HyMt2Light2Bit), AssetStatus::Ready);
        assert_eq!(
            hub.translate_model_path(ModelAssetId::HyMt2Light2Bit),
            Some(empty_path.clone())
        );

        hub.delete_asset(ModelAssetId::HyMt2Light2Bit).unwrap();
        assert!(!empty_path.exists());
        assert!(!empty_spec.part_path(models.path()).exists());
        assert_eq!(hub.asset_status(ModelAssetId::HyMt2Light2Bit), AssetStatus::NotDownloaded);

        let llama = runtime.path().join(llama_server_bin_name());
        fs::write(&llama, b"bin").unwrap();
        assert_eq!(hub.find_llama_server(), Some(llama));

        let ort = runtime.path().join(ort_dylib_name());
        fs::write(&ort, b"lib").unwrap();
        if std::env::var_os("ORT_DYLIB_PATH").is_none() {
            assert_eq!(hub.find_onnxruntime_dylib(), Some(ort));
        }
    }

    #[test]
    fn handle_ensure_downloaded_uses_custom_mirror() {
        let payload = b"gguf-custom-mirror-payload".to_vec();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_payload = payload.clone();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let req = read_http_request(&mut stream);
            assert!(req.starts_with("GET /hymt2/Hy-MT2-1.8B-2Bit.gguf "));
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                server_payload.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&server_payload).unwrap();
        });

        let models = TempDir::new("e2e-models");
        let runtime = TempDir::new("e2e-runtime");
        let hub = ModelHubHandle::new(models.path().to_path_buf(), runtime.path().to_path_buf());
        hub.set_mirror(ModelMirror::Custom, Some(format!("http://{addr}")));

        assert_eq!(hub.ensure_downloaded(ModelAssetId::HyMt2Light2Bit), Ok(()));
        handle.join().unwrap();

        assert_eq!(hub.asset_status(ModelAssetId::HyMt2Light2Bit), AssetStatus::Ready);
        let path = hub
            .translate_model_path(ModelAssetId::HyMt2Light2Bit)
            .expect("model path should exist");
        assert_eq!(fs::read(&path).unwrap(), payload);

        hub.delete_asset(ModelAssetId::HyMt2Light2Bit).unwrap();
        assert_eq!(
            hub.asset_status(ModelAssetId::HyMt2Light2Bit),
            AssetStatus::NotDownloaded
        );
    }
}
