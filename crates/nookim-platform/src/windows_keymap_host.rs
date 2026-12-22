use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::ptr::null;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject,
};

use crate::KeymapRuntimeState;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 检测本机是否正在运行外部 Kanata 进程（防双重改键冲突，给用户明确迁移引导）。
pub fn is_kanata_running() -> bool {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let nul = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..nul]);
                let lower = name.to_ascii_lowercase();
                if lower == "kanata.exe" || lower.starts_with("kanata_") {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
        found
    }
}

struct WorkerProcess {
    child: Child,
    stdin: Option<ChildStdin>,
    job: HANDLE,
}

// SAFETY: HANDLE 仅在 Mutex 串行保护下访问，用于管理单一子进程 Job Object。
unsafe impl Send for WorkerProcess {}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if let Some(mut stdin) = self.stdin.take() {
            let _ = writeln!(stdin, "CMD:STOP");
            let _ = stdin.flush();
            drop(stdin);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        let mut exited = false;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    exited = true;
                    break;
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
        if !exited {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        if !self.job.is_null() {
            unsafe {
                CloseHandle(self.job);
            }
        }
    }
}

/// 主进程侧 Windows Keymap Worker 托管器：
/// - 通过 Win32 Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) 绑定生命周期，主进程异常退出时内核自动回收 Worker；
/// - 崩溃不无限重启，直接转入 `Faulted` 并上报托盘提醒；
/// - 支持随时暂停、恢复、更新排除应用名单与一键急停。
pub struct WindowsKeymapHost {
    worker: Mutex<Option<WorkerProcess>>,
    state: Arc<Mutex<KeymapRuntimeState>>,
    version: Arc<AtomicU64>,
    excluded_apps: Mutex<Vec<String>>,
}

impl WindowsKeymapHost {
    pub fn new(excluded_apps: Vec<String>) -> Self {
        Self {
            worker: Mutex::new(None),
            state: Arc::new(Mutex::new(KeymapRuntimeState::Disabled)),
            version: Arc::new(AtomicU64::new(0)),
            excluded_apps: Mutex::new(excluded_apps),
        }
    }

    pub fn state(&self) -> KeymapRuntimeState {
        self.state
            .lock()
            .map(|s| s.clone())
            .unwrap_or(KeymapRuntimeState::Disabled)
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn start(&self) -> Result<(), String> {
        if is_kanata_running() {
            return Err("检测到 Kanata 正在运行：请先退出 Kanata 后再启用桌角 Mac 键位".into());
        }

        let mut guard = self
            .worker
            .lock()
            .map_err(|_| "keymap host lock poisoned".to_string())?;
        if guard.is_some() {
            return Ok(());
        }

        let exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序路径: {e}"))?;
        let excluded_arg = self
            .excluded_apps
            .lock()
            .map(|v| v.join(";"))
            .unwrap_or_default();

        let mut child = Command::new(exe)
            .args(["--worker", "keymap", "--exclude", &excluded_arg])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("拉起 Keymap Worker 失败: {e}"))?;

        let job = create_kill_on_close_job(&child);
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();

        if let Ok(mut st) = self.state.lock() {
            *st = KeymapRuntimeState::Active;
        }
        self.version.fetch_add(1, Ordering::Relaxed);

        if let Some(stdout) = stdout {
            let state_slot = self.state.clone();
            let version_slot = self.version.clone();
            let _ = thread::Builder::new()
                .name("nookim-keymap-monitor".into())
                .spawn(move || {
                    let reader = BufReader::new(stdout);
                    let mut saw_clean_or_emergency = false;
                    for line in reader.lines().map_while(Result::ok) {
                        let next_state = if line == "STATUS:ACTIVE" {
                            Some(KeymapRuntimeState::Active)
                        } else if line == "STATUS:PAUSED" {
                            Some(KeymapRuntimeState::Paused)
                        } else if line == "STATUS:SUSPENDED_ELEVATED" {
                            Some(KeymapRuntimeState::SuspendedElevated)
                        } else if let Some(app) = line.strip_prefix("STATUS:SUSPENDED_APP:") {
                            Some(KeymapRuntimeState::SuspendedApp(app.to_string()))
                        } else if line == "STATUS:EMERGENCY_STOPPED" {
                            saw_clean_or_emergency = true;
                            Some(KeymapRuntimeState::EmergencyStopped)
                        } else if let Some(err) = line.strip_prefix("STATUS:FAULTED:") {
                            saw_clean_or_emergency = true;
                            Some(KeymapRuntimeState::Faulted(err.to_string()))
                        } else if let Some(msg) = line.strip_prefix("STATUS:LOG:") {
                            eprintln!("[nookim-keymap-worker] {msg}");
                            None
                        } else {
                            None
                        };

                        if let Some(ns) = next_state {
                            if let Ok(mut st) = state_slot.lock() {
                                *st = ns;
                            }
                            version_slot.fetch_add(1, Ordering::Relaxed);
                        }
                    }

                    // Worker 意外退出且不是用户关闭/急停：标为异常故障（严禁死循环重启）
                    if !saw_clean_or_emergency
                        && let Ok(mut st) = state_slot.lock()
                        && !matches!(
                            *st,
                            KeymapRuntimeState::Disabled
                                | KeymapRuntimeState::EmergencyStopped
                                | KeymapRuntimeState::Faulted(_)
                        )
                    {
                        *st = KeymapRuntimeState::Faulted("Worker 进程异常退出".into());
                        version_slot.fetch_add(1, Ordering::Relaxed);
                    }
                });
        }

        *guard = Some(WorkerProcess { child, stdin, job });
        Ok(())
    }

    pub fn stop(&self) {
        if let Ok(mut st) = self.state.lock() {
            *st = KeymapRuntimeState::Disabled;
        }
        if let Ok(mut guard) = self.worker.lock() {
            // Drop 会优雅发送 CMD:STOP 并回收子进程与 Job Object
            let _ = guard.take();
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn emergency_stop(&self) {
        if let Ok(mut st) = self.state.lock() {
            *st = KeymapRuntimeState::EmergencyStopped;
        }
        if let Ok(mut guard) = self.worker.lock() {
            let _ = guard.take();
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_paused(&self, paused: bool) {
        let cmd = if paused { "CMD:PAUSE" } else { "CMD:RESUME" };
        if let Ok(mut guard) = self.worker.lock()
            && let Some(proc) = guard.as_mut()
            && let Some(stdin) = proc.stdin.as_mut()
        {
            let _ = writeln!(stdin, "{cmd}");
            let _ = stdin.flush();
        }
    }

    pub fn update_excluded_apps(&self, apps: Vec<String>) {
        if let Ok(mut ex) = self.excluded_apps.lock() {
            *ex = apps.clone();
        }
        if let Ok(mut guard) = self.worker.lock()
            && let Some(proc) = guard.as_mut()
            && let Some(stdin) = proc.stdin.as_mut()
        {
            let _ = writeln!(stdin, "CMD:EXCLUDE:{}", apps.join(";"));
            let _ = stdin.flush();
        }
    }
}

fn create_kill_on_close_job(child: &Child) -> HANDLE {
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return std::ptr::null_mut();
        }
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        if ok != 0 {
            let proc_handle = child.as_raw_handle() as HANDLE;
            let _ = AssignProcessToJobObject(job, proc_handle);
        }
        job
    }
}
