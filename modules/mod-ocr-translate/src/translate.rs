use std::{
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

use mod_model_hub::{ModelAssetId, ModelHubHandle};
use serde::{Deserialize, Serialize};
use serde_json::json;

const STARTUP_TIMEOUT: Duration = Duration::from_secs(25);
const HEALTH_POLL_INTERVAL: Duration = Duration::from_millis(200);
const WATCHDOG_INTERVAL: Duration = Duration::from_secs(10);
const DEFAULT_GPU_LAYERS: i32 = 99;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetLang {
    Auto,
    ZhCn,
    En,
    Ja,
}

impl TargetLang {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自动",
            Self::ZhCn => "简体中文",
            Self::En => "English",
            Self::Ja => "日本語",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TranslateWorkerStatus {
    Stopped,
    Starting,
    Ready { port: u16, backend: String },
    MissingModel,
    MissingRuntime,
    Error(String),
}

pub fn detect_target_lang(text: &str) -> TargetLang {
    let mut cjk = 0usize;
    let mut total = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        total += 1;
        if is_cjk_char(ch) {
            cjk += 1;
        }
    }
    if total == 0 {
        return TargetLang::ZhCn;
    }
    if (cjk as f32 / total as f32) >= 0.25 {
        TargetLang::En
    } else {
        TargetLang::ZhCn
    }
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{3040}'..='\u{30FF}'
            | '\u{3400}'..='\u{4DBF}'
            | '\u{4E00}'..='\u{9FFF}'
            | '\u{F900}'..='\u{FAFF}'
    )
}

pub fn build_llama_server_args(model_path: &Path, port: u16, gpu_layers: i32) -> Vec<String> {
    vec![
        "-m".into(),
        model_path.to_string_lossy().into_owned(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "-c".into(),
        "4096".into(),
        "-ngl".into(),
        gpu_layers.to_string(),
        "--log-disable".into(),
    ]
}

pub fn build_translate_messages(text: &str, target: TargetLang) -> Vec<serde_json::Value> {
    let resolved = match target {
        TargetLang::Auto => detect_target_lang(text),
        other => other,
    };
    let target_name = resolved.label();
    vec![
        json!({
            "role": "system",
            "content": format!(
                "你是精准的本地离线翻译引擎。只输出翻译结果，不要任何解释、引号或额外内容。严格保留代码标识符、JSON 键名、URL、{{{{placeholders}}}}、%d、%s 等占位符与原有换行结构。"
            )
        }),
        json!({
            "role": "user",
            "content": format!("将以下内容翻译为{target_name}：\n{text}")
        }),
    ]
}

struct WorkerState {
    status: TranslateWorkerStatus,
    child: Option<Child>,
    port: Option<u16>,
    active_tier: Option<ModelAssetId>,
    last_used: Instant,
    shutdown: bool,
}

struct TranslateWorkerInner {
    hub: ModelHubHandle,
    tier: Mutex<ModelAssetId>,
    idle_unload_secs: AtomicU64,
    state: Mutex<WorkerState>,
    start_lock: Mutex<()>,
    watchdog_running: AtomicBool,
    http_agent: ureq::Agent,
    health_agent: ureq::Agent,
}

impl TranslateWorkerInner {
    fn kill_child_locked(state: &mut WorkerState) {
        if let Some(mut child) = state.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        state.port = None;
        state.active_tier = None;
    }
}

pub struct TranslateWorker {
    inner: Arc<TranslateWorkerInner>,
}

impl Drop for TranslateWorker {
    fn drop(&mut self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.shutdown = true;
            TranslateWorkerInner::kill_child_locked(&mut state);
            state.status = TranslateWorkerStatus::Stopped;
        }
    }
}

impl TranslateWorker {
    pub fn new(hub: ModelHubHandle, idle_unload_secs: u64) -> Self {
        let http_agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        let health_agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(1)))
            .build()
            .into();

        Self {
            inner: Arc::new(TranslateWorkerInner {
                hub,
                tier: Mutex::new(ModelAssetId::HyMt3Q4Km),
                idle_unload_secs: AtomicU64::new(idle_unload_secs),
                state: Mutex::new(WorkerState {
                    status: TranslateWorkerStatus::Stopped,
                    child: None,
                    port: None,
                    active_tier: None,
                    last_used: Instant::now(),
                    shutdown: false,
                }),
                start_lock: Mutex::new(()),
                watchdog_running: AtomicBool::new(false),
                http_agent,
                health_agent,
            }),
        }
    }

    pub fn hub(&self) -> &ModelHubHandle {
        &self.inner.hub
    }

    pub fn set_idle_unload_secs(&self, secs: u64) {
        self.inner.idle_unload_secs.store(secs, Ordering::Relaxed);
    }

    pub fn set_translate_tier(&self, tier: ModelAssetId) {
        if let Ok(mut guard) = self.inner.tier.lock() {
            *guard = tier;
        }
    }

    pub fn translate_tier(&self) -> ModelAssetId {
        self.inner
            .tier
            .lock()
            .map(|g| *g)
            .unwrap_or(ModelAssetId::HyMt3Q4Km)
    }

    pub fn worker_status(&self) -> TranslateWorkerStatus {
        self.inner
            .state
            .lock()
            .map(|s| s.status.clone())
            .unwrap_or(TranslateWorkerStatus::Error("翻译引擎状态锁异常".into()))
    }

    pub fn shutdown(&self) {
        if let Ok(mut state) = self.inner.state.lock() {
            TranslateWorkerInner::kill_child_locked(&mut state);
            state.status = TranslateWorkerStatus::Stopped;
        }
    }

    pub fn translate_text(&self, text: &str, target: TargetLang) -> Result<String, String> {
        if text.trim().is_empty() {
            return Ok(String::new());
        }

        let port = self.ensure_ready()?;
        let messages = build_translate_messages(text, target);
        let body = json!({
            "messages": messages,
            "temperature": 0.1,
            "stream": false,
        });

        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        let mut resp = self
            .inner
            .http_agent
            .post(&url)
            .send_json(&body)
            .map_err(|e| format!("本地翻译请求失败：{e}"))?;

        let status = resp.status().as_u16();
        if status != 200 {
            return Err(format!("本地翻译服务返回异常状态码：{status}"));
        }

        let payload: serde_json::Value = resp
            .body_mut()
            .read_json()
            .map_err(|e| format!("解析翻译响应失败：{e}"))?;

        let translated = payload
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .ok_or_else(|| "翻译响应缺少译文内容".to_string())?;

        if let Ok(mut state) = self.inner.state.lock() {
            state.last_used = Instant::now();
        }
        Ok(translated)
    }

    fn ensure_ready(&self) -> Result<u16, String> {
        let _start_guard = self
            .inner
            .start_lock
            .lock()
            .map_err(|_| "翻译启动锁异常".to_string())?;

        let tier = self.translate_tier();
        let Some(model_path) = self.inner.hub.translate_model_path(tier) else {
            if let Ok(mut state) = self.inner.state.lock() {
                TranslateWorkerInner::kill_child_locked(&mut state);
                state.status = TranslateWorkerStatus::MissingModel;
            }
            self.inner.hub.start_download_async(tier);
            return Err(format!(
                "{}尚未下载，已在后台自动开始下载（{}），请稍候重试",
                tier.display_name(),
                tier.size_label()
            ));
        };

        let Some(server_bin) = self.inner.hub.find_llama_server() else {
            if let Ok(mut state) = self.inner.state.lock() {
                TranslateWorkerInner::kill_child_locked(&mut state);
                state.status = TranslateWorkerStatus::MissingRuntime;
            }
            return Err(
                "未找到 llama-server 运行时，请在模型中心完成运行时安装后重试".into(),
            );
        };

        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| "翻译状态锁异常".to_string())?;
            state.shutdown = false;
            if state.active_tier == Some(tier)
                && let Some(port) = state.port
                && let Some(child) = state.child.as_mut()
                && matches!(child.try_wait(), Ok(None))
            {
                state.last_used = Instant::now();
                return Ok(port);
            }
            TranslateWorkerInner::kill_child_locked(&mut state);
            state.status = TranslateWorkerStatus::Starting;
        }

        let gpu_attempt = self.spawn_and_wait(&server_bin, &model_path, DEFAULT_GPU_LAYERS, "GPU");
        let (child, port, backend) = match gpu_attempt {
            Ok(ok) => ok,
            Err(SpawnError::EarlyExit(_)) => {
                self.spawn_and_wait(&server_bin, &model_path, 0, "CPU").map_err(|e| {
                    let msg = e.into_message();
                    if let Ok(mut state) = self.inner.state.lock() {
                        state.status = TranslateWorkerStatus::Error(msg.clone());
                    }
                    msg
                })?
            }
            Err(err) => {
                let msg = err.into_message();
                if let Ok(mut state) = self.inner.state.lock() {
                    state.status = TranslateWorkerStatus::Error(msg.clone());
                }
                return Err(msg);
            }
        };

        {
            let mut state = self
                .inner
                .state
                .lock()
                .map_err(|_| "翻译状态锁异常".to_string())?;
            state.child = Some(child);
            state.port = Some(port);
            state.active_tier = Some(tier);
            state.last_used = Instant::now();
            state.status = TranslateWorkerStatus::Ready { port, backend };
        }

        self.ensure_watchdog();
        Ok(port)
    }

    fn spawn_and_wait(
        &self,
        server_bin: &Path,
        model_path: &Path,
        gpu_layers: i32,
        backend: &str,
    ) -> Result<(Child, u16, String), SpawnError> {
        let port = pick_ephemeral_port().map_err(SpawnError::Other)?;
        let args = build_llama_server_args(model_path, port, gpu_layers);

        let mut cmd = Command::new(server_bin);
        cmd.args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| SpawnError::Other(format!("启动 llama-server 失败：{e}")))?;

        let health_url = format!("http://127.0.0.1:{port}/health");
        let deadline = Instant::now() + STARTUP_TIMEOUT;
        while Instant::now() < deadline {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(SpawnError::EarlyExit(format!(
                    "llama-server（{backend} 模式）提前退出：{status}"
                )));
            }
            if let Ok(resp) = self.inner.health_agent.get(&health_url).call()
                && resp.status().as_u16() == 200
            {
                return Ok((child, port, backend.to_string()));
            }
            thread::sleep(HEALTH_POLL_INTERVAL);
        }

        let _ = child.kill();
        let _ = child.wait();
        Err(SpawnError::Other(format!(
            "等待 llama-server（{backend} 模式）就绪超时"
        )))
    }

    fn ensure_watchdog(&self) {
        if self
            .inner
            .watchdog_running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let inner = Arc::clone(&self.inner);
        let spawned = thread::Builder::new()
            .name("nookim-translate-watchdog".into())
            .spawn(move || {
                loop {
                    thread::sleep(WATCHDOG_INTERVAL);
                    let idle_limit =
                        Duration::from_secs(inner.idle_unload_secs.load(Ordering::Relaxed));
                    let Ok(mut state) = inner.state.lock() else {
                        break;
                    };
                    if state.shutdown || state.child.is_none() {
                        break;
                    }
                    if state.last_used.elapsed() >= idle_limit {
                        TranslateWorkerInner::kill_child_locked(&mut state);
                        state.status = TranslateWorkerStatus::Stopped;
                        break;
                    }
                }
                inner.watchdog_running.store(false, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.inner.watchdog_running.store(false, Ordering::SeqCst);
        }
    }
}

enum SpawnError {
    EarlyExit(String),
    Other(String),
}

impl SpawnError {
    fn into_message(self) -> String {
        match self {
            Self::EarlyExit(s) | Self::Other(s) => s,
        }
    }
}

fn pick_ephemeral_port() -> Result<u16, String> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| format!("分配本地翻译服务端口失败：{e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("读取本地翻译服务端口失败：{e}"))?
        .port();
    Ok(port)
}
