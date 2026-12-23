use std::net::ToSocketAddrs;
use std::time::{Duration, Instant};

const MACOS_TERMINAL_OPTIONS: &[(&str, &str)] = &[
    ("terminal", "Terminal"),
    ("iterm", "iTerm2"),
    ("ghostty", "Ghostty"),
    ("wezterm", "WezTerm"),
    ("warp", "Warp"),
    ("kitty", "Kitty"),
    ("alacritty", "Alacritty"),
];

const WINDOWS_TERMINAL_OPTIONS: &[(&str, &str)] = &[
    ("wt", "Windows Terminal"),
    ("powershell", "PowerShell"),
    ("pwsh", "PowerShell 7"),
    ("cmd", "CMD"),
    ("wezterm", "WezTerm"),
    ("alacritty", "Alacritty"),
];

pub fn validate_ssh_alias(alias: &str) -> Result<(), String> {
    if alias.is_empty() {
        return Err("SSH 主机别名不能为空".into());
    }
    if alias.starts_with('-') {
        return Err("SSH 主机别名不能以 '-' 开头".into());
    }
    for ch in alias.chars() {
        if ch.is_control()
            || ch.is_whitespace()
            || matches!(
                ch,
                ';' | '|'
                    | '&'
                    | '`'
                    | '$'
                    | '\''
                    | '"'
                    | '\\'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '{'
                    | '}'
                    | '['
                    | ']'
                    | '!'
                    | '*'
                    | '?'
                    | '~'
                    | '#'
                    | '^'
                    | '%'
            )
        {
            return Err(format!("SSH 主机别名包含非法字符: {ch:?}"));
        }
    }
    Ok(())
}

pub fn available_terminal_options(is_macos: bool) -> &'static [(&'static str, &'static str)] {
    if is_macos {
        MACOS_TERMINAL_OPTIONS
    } else {
        WINDOWS_TERMINAL_OPTIONS
    }
}

pub fn terminal_command_args(
    preferred: Option<&str>,
    alias: &str,
    is_macos: bool,
) -> (String, Vec<String>) {
    let normalized = preferred
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);

    if is_macos {
        match normalized.as_deref() {
            Some("iterm" | "iterm2" | "iterm.app" | "iterm2.app") => (
                "osascript".into(),
                vec![
                    "-e".into(),
                    "on run argv".into(),
                    "-e".into(),
                    "tell application \"iTerm\" to activate".into(),
                    "-e".into(),
                    "tell application \"iTerm\" to create window with default profile command (\"ssh \" & quoted form of item 1 of argv)".into(),
                    "-e".into(),
                    "end run".into(),
                    "--".into(),
                    alias.into(),
                ],
            ),
            Some("ghostty" | "ghostty.app") => (
                "open".into(),
                vec![
                    "-na".into(),
                    "Ghostty".into(),
                    "--args".into(),
                    "-e".into(),
                    "ssh".into(),
                    alias.into(),
                ],
            ),
            Some("wezterm" | "wezterm.app") => (
                "wezterm".into(),
                vec!["start".into(), "--".into(), "ssh".into(), alias.into()],
            ),
            Some("warp" | "warp.app") => (
                "open".into(),
                vec![
                    "-na".into(),
                    "Warp".into(),
                    "--args".into(),
                    "ssh".into(),
                    alias.into(),
                ],
            ),
            Some("kitty" | "kitty.app") => (
                "kitty".into(),
                vec!["--".into(), "ssh".into(), alias.into()],
            ),
            Some("alacritty" | "alacritty.app") => (
                "alacritty".into(),
                vec!["-e".into(), "ssh".into(), alias.into()],
            ),
            _ => (
                "osascript".into(),
                vec![
                    "-e".into(),
                    "on run argv".into(),
                    "-e".into(),
                    "tell application \"Terminal\" to activate".into(),
                    "-e".into(),
                    "tell application \"Terminal\" to do script (\"ssh \" & quoted form of item 1 of argv)".into(),
                    "-e".into(),
                    "end run".into(),
                    "--".into(),
                    alias.into(),
                ],
            ),
        }
    } else {
        match normalized.as_deref() {
            Some("powershell" | "powershell.exe") => (
                "powershell.exe".into(),
                vec![
                    "-NoExit".into(),
                    "-Command".into(),
                    format!("ssh {}", quote_powershell_single(alias)),
                ],
            ),
            Some("pwsh" | "pwsh.exe") => (
                "pwsh.exe".into(),
                vec![
                    "-NoExit".into(),
                    "-Command".into(),
                    format!("ssh {}", quote_powershell_single(alias)),
                ],
            ),
            Some("cmd" | "cmd.exe") => (
                "cmd.exe".into(),
                vec!["/k".into(), "ssh".into(), alias.into()],
            ),
            Some("wezterm" | "wezterm.exe" | "wezterm-gui.exe") => (
                "wezterm.exe".into(),
                vec!["start".into(), "--".into(), "ssh".into(), alias.into()],
            ),
            Some("alacritty" | "alacritty.exe") => (
                "alacritty.exe".into(),
                vec!["-e".into(), "ssh".into(), alias.into()],
            ),
            _ => (
                "wt.exe".into(),
                vec!["new-tab".into(), "--".into(), "ssh".into(), alias.into()],
            ),
        }
    }
}

pub fn vscode_remote_args(alias: &str) -> (String, Vec<String>) {
    (
        "code".into(),
        vec!["--remote".into(), format!("ssh-remote+{alias}")],
    )
}

pub fn probe_tcp(host: &str, port: u16, timeout: Duration) -> Result<Duration, String> {
    let trimmed = host.trim();
    if trimmed.is_empty() {
        return Err("主机地址为空".into());
    }
    let addrs = (trimmed, port)
        .to_socket_addrs()
        .map_err(|e| format!("解析地址 {trimmed}:{port} 失败: {e}"))?;

    let mut last_err = None;
    for addr in addrs {
        let start = Instant::now();
        match std::net::TcpStream::connect_timeout(&addr, timeout) {
            Ok(_stream) => return Ok(start.elapsed()),
            Err(e) => last_err = Some(e),
        }
    }

    match last_err {
        Some(e) => Err(format!("无法连接 {trimmed}:{port}: {e}")),
        None => Err(format!("未解析到 {trimmed}:{port} 的可用地址")),
    }
}

fn quote_powershell_single(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}
