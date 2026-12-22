#[cfg(unix)]
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::path::PathBuf;
use std::process::Command;
use std::sync::mpsc;

use serde::{Deserialize, Serialize};

use crate::{PlatformError, PlatformResult};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum IpcRequest {
    Ping,
    Notify {
        title: String,
        #[serde(default)]
        subtitle: Option<String>,
        #[serde(default)]
        body: String,
        #[serde(default)]
        url: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub delivered_via: Option<String>,
}

impl IpcResponse {
    pub fn ok(message: impl Into<String>) -> Self {
        Self {
            ok: true,
            message: Some(message.into()),
            version: None,
            delivered_via: None,
        }
    }

    pub fn err(message: impl Into<String>) -> Self {
        Self {
            ok: false,
            message: Some(message.into()),
            version: None,
            delivered_via: None,
        }
    }
}

/// 跨平台系统原生通知（macOS: osascript argv 安全传参；Windows: WinRT Toast PowerShell）。
pub fn show_system_notification(
    title: &str,
    subtitle: Option<&str>,
    body: &str,
    _url: Option<&str>,
) -> PlatformResult<()> {
    let title = title.trim();
    if title.is_empty() {
        return Err(PlatformError::System("notification title is empty".into()));
    }
    #[cfg(target_os = "macos")]
    {
        // 通过 `on run argv` 传参，避免标题/正文中的引号、反斜杠或换行符引发脚本注入。
        let script = r#"on run argv
    set nBody to item 1 of argv
    set nTitle to item 2 of argv
    set nSub to item 3 of argv
    if nSub is "" then
        display notification nBody with title nTitle
    else
        display notification nBody with title nTitle subtitle nSub
    end if
end run"#;
        let status = Command::new("/usr/bin/osascript")
            .arg("-e")
            .arg(script)
            .arg(body)
            .arg(title)
            .arg(subtitle.unwrap_or(""))
            .status()
            .map_err(|e| PlatformError::System(format!("failed to invoke osascript: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::System(format!(
                "osascript exited with status {status}"
            )))
        }
    }
    #[cfg(target_os = "windows")]
    {
        // 通过环境变量传递文本给 PowerShell，避免命令行转义注入。
        let ps = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null
$title = [System.Security.SecurityElement]::Escape($env:NOOKIM_NOTIFY_TITLE)
$body = [System.Security.SecurityElement]::Escape($env:NOOKIM_NOTIFY_BODY)
$sub = [System.Security.SecurityElement]::Escape($env:NOOKIM_NOTIFY_SUBTITLE)
$line3 = if ($sub) { "<text>$sub</text>" } else { "" }
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml("<toast><visual><binding template='ToastGeneric'><text>$title</text>$line3<text>$body</text></binding></visual></toast>")
$toast = New-Object Windows.UI.Notifications.ToastNotification $xml
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Nookim').Show($toast)
"#;
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let status = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", ps])
            .env("NOOKIM_NOTIFY_TITLE", title)
            .env("NOOKIM_NOTIFY_BODY", body)
            .env("NOOKIM_NOTIFY_SUBTITLE", subtitle.unwrap_or(""))
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map_err(|e| PlatformError::System(format!("failed to invoke powershell: {e}")))?;
        if status.success() {
            Ok(())
        } else {
            Err(PlatformError::System(format!(
                "powershell toast exited with status {status}"
            )))
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let _ = (subtitle, body);
        Err(PlatformError::Unsupported(
            "system notification unsupported on this platform".into(),
        ))
    }
}

/// 返回本机单用户 IPC 端点描述路径（macOS/Unix 为私有 Unix Domain Socket）。
#[cfg(unix)]
pub fn ipc_socket_path() -> PathBuf {
    let uid = unsafe { getuid() };
    PathBuf::from(format!("/tmp/nookim-ipc-{uid}/ipc.sock"))
}

#[cfg(unix)]
unsafe extern "C" {
    fn getuid() -> u32;
}

#[cfg(unix)]
fn ensure_private_ipc_dir(path: &std::path::Path) -> PlatformResult<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = path
        .parent()
        .ok_or_else(|| PlatformError::System("invalid ipc socket path".into()))?;
    if !dir.exists() {
        std::fs::create_dir_all(dir)
            .map_err(|e| PlatformError::System(format!("create ipc dir failed: {e}")))?;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
        .map_err(|e| PlatformError::System(format!("chmod ipc dir failed: {e}")))?;
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| PlatformError::System(format!("stat ipc dir failed: {e}")))?;
    let my_uid = unsafe { getuid() };
    if !meta.is_dir() || meta.uid() != my_uid || (meta.mode() & 0o077) != 0 {
        return Err(PlatformError::System(
            "ipc directory ownership or permissions are unsafe".into(),
        ));
    }
    Ok(())
}

/// 后台 IPC 守护句柄（退出时自动清理 socket 文件）。
pub struct IpcServerHandle {
    #[cfg(unix)]
    socket_path: PathBuf,
    _shutdown_tx: Option<mpsc::Sender<()>>,
}

impl Drop for IpcServerHandle {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            let _ = std::fs::remove_file(&self.socket_path);
        }
    }
}

/// 启动本机单用户 IPC 服务端（Unix Domain Socket，零 TCP 端口占用）。
/// 收到 `Notify` 请求时直接调用系统原生通知并返回回执；若后续要接 GPUI 悬浮卡片可在此处再投递事件。
pub fn start_ipc_server() -> PlatformResult<IpcServerHandle> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        use std::os::unix::net::UnixListener;

        let socket_path = ipc_socket_path();
        ensure_private_ipc_dir(&socket_path)?;
        if socket_path.exists() {
            let _ = std::fs::remove_file(&socket_path);
        }
        let listener = UnixListener::bind(&socket_path)
            .map_err(|e| PlatformError::System(format!("bind ipc socket failed: {e}")))?;
        let _ = std::fs::set_permissions(&socket_path, std::fs::Permissions::from_mode(0o600));

        let (tx, _rx) = mpsc::channel::<()>();
        let path_for_thread = socket_path.clone();
        std::thread::Builder::new()
            .name("nookim-ipc".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else {
                        break;
                    };
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(3)));
                    let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
                    let resp = handle_stream(&stream);
                    if let Ok(line) = serde_json::to_string(&resp) {
                        let _ = stream.write_all(line.as_bytes());
                        let _ = stream.write_all(b"\n");
                        let _ = stream.flush();
                    }
                }
                let _ = std::fs::remove_file(&path_for_thread);
            })
            .map_err(|e| PlatformError::System(format!("spawn ipc thread failed: {e}")))?;

        Ok(IpcServerHandle {
            socket_path,
            _shutdown_tx: Some(tx),
        })
    }
    #[cfg(not(unix))]
    {
        // Windows 命名管道将在 Windows 环境验证后接入；当前 CLI 通知仍可直接走原生 Toast。
        Ok(IpcServerHandle { _shutdown_tx: None })
    }
}

#[cfg(unix)]
fn handle_stream(stream: &std::os::unix::net::UnixStream) -> IpcResponse {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    match reader.read_line(&mut line) {
        Ok(0) | Err(_) => return IpcResponse::err("empty or unreadable ipc request"),
        Ok(_) => {}
    }
    let req: IpcRequest = match serde_json::from_str(line.trim()) {
        Ok(r) => r,
        Err(e) => return IpcResponse::err(format!("invalid ipc json: {e}")),
    };
    dispatch_request(req)
}

#[cfg(unix)]
fn dispatch_request(req: IpcRequest) -> IpcResponse {
    match req {
        IpcRequest::Ping => IpcResponse {
            ok: true,
            message: Some("pong".into()),
            version: Some(env!("CARGO_PKG_VERSION").into()),
            delivered_via: Some("ipc".into()),
        },
        IpcRequest::Notify {
            title,
            subtitle,
            body,
            url,
        } => match show_system_notification(&title, subtitle.as_deref(), &body, url.as_deref()) {
            Ok(()) => IpcResponse {
                ok: true,
                message: Some("notified".into()),
                version: None,
                delivered_via: Some("ipc".into()),
            },
            Err(e) => IpcResponse::err(e.to_string()),
        },
    }
}

/// 通过本机 IPC 发送命令给正在运行的桌角实例。
pub fn send_ipc_request(req: &IpcRequest) -> PlatformResult<IpcResponse> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;

        let socket_path = ipc_socket_path();
        if !socket_path.exists() {
            return Err(PlatformError::System("nookim ipc socket not found".into()));
        }
        let mut stream = UnixStream::connect(&socket_path)
            .map_err(|e| PlatformError::System(format!("connect ipc socket failed: {e}")))?;
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
        let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(3)));
        let payload = serde_json::to_string(req)
            .map_err(|e| PlatformError::System(format!("serialize ipc request failed: {e}")))?;
        stream
            .write_all(payload.as_bytes())
            .and_then(|_| stream.write_all(b"\n"))
            .and_then(|_| stream.flush())
            .map_err(|e| PlatformError::System(format!("write ipc request failed: {e}")))?;

        let mut reader = BufReader::new(stream);
        let mut reply = String::new();
        reader
            .read_line(&mut reply)
            .map_err(|e| PlatformError::System(format!("read ipc response failed: {e}")))?;
        serde_json::from_str(reply.trim())
            .map_err(|e| PlatformError::System(format!("invalid ipc response json: {e}")))
    }
    #[cfg(not(unix))]
    {
        let _ = req;
        Err(PlatformError::Unsupported(
            "named pipe ipc not yet enabled on this platform".into(),
        ))
    }
}
