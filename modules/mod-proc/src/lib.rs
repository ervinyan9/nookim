use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use listeners::Protocol;
use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleError, ModuleManifest,
    ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs,
};
use sysinfo::{Pid, ProcessRefreshKind, ProcessStatus, ProcessesToUpdate, Signal, System};

const SNAPSHOT_TTL: Duration = Duration::from_millis(1500);
const TERM_WAIT_TIMEOUT: Duration = Duration::from_millis(800);
const TERM_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// 单个监听中或高负载的开发进程快照（纯跨平台数据结构）。
#[derive(Debug, Clone)]
pub struct ProcEntry {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub name: String,
    pub display_name: String,
    pub exe_path: String,
    pub cwd: Option<String>,
    pub cmd_line: String,
    pub ports: Vec<u16>,
    pub memory_mb: f64,
    pub cpu_percent: f32,
    pub is_orphan: bool,
    pub killable: bool,
}

#[derive(Default)]
struct ProcCache {
    fetched_at: Option<Instant>,
    entries: Vec<ProcEntry>,
}

/// 跨平台按需进程与端口速查模块（macOS & Windows 双端一致，零后台轮询，零外部命令行依赖）。
pub struct ProcModule {
    manifest: ModuleManifest,
    cache: Mutex<ProcCache>,
}

impl Default for ProcModule {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcModule {
    pub fn new() -> Self {
        Self {
            manifest: ModuleManifest {
                id: "builtin.proc",
                name: "进程与端口",
                icon: "terminal",
                triggers: &["proc", "port", "kill", "进程", "端口"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            cache: Mutex::new(ProcCache::default()),
        }
    }

    fn snapshot(&self, force_refresh: bool) -> Vec<ProcEntry> {
        if let Ok(cache) = self.cache.lock()
            && !force_refresh
            && let Some(ts) = cache.fetched_at
            && ts.elapsed() < SNAPSHOT_TTL
        {
            return cache.entries.clone();
        }
        let entries = scan_dev_processes();
        if let Ok(mut cache) = self.cache.lock() {
            cache.fetched_at = Some(Instant::now());
            cache.entries = entries.clone();
        }
        entries
    }

    fn invalidate_cache(&self) {
        if let Ok(mut cache) = self.cache.lock() {
            cache.fetched_at = None;
        }
    }
}

impl NookimModule for ProcModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let raw = input.raw_input.trim();
        if raw.is_empty() {
            return Vec::new();
        }
        let lower = raw.to_ascii_lowercase();
        let is_port_digits = (2..=5).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_digit());
        let trigger_match = lower == "proc"
            || lower == "port"
            || lower == "kill"
            || raw == "进程"
            || raw == "端口"
            || lower.starts_with("proc ")
            || lower.starts_with("port ")
            || lower.starts_with("kill ")
            || raw.starts_with("进程 ")
            || raw.starts_with("端口 ");

        if !trigger_match && !is_port_digits {
            return Vec::new();
        }

        let filter = if is_port_digits {
            lower
        } else {
            raw.split_once(char::is_whitespace)
                .map(|(_, rest)| rest.trim().to_ascii_lowercase())
                .unwrap_or_default()
        };

        let entries = self.snapshot(false);
        let mut hits = Vec::new();
        for entry in entries {
            if !matches_filter(&entry, &filter) {
                continue;
            }
            hits.push(build_proc_hit(self.manifest.id, &entry, !filter.is_empty()));
        }
        hits.truncate(24);
        hits
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if let Some(url) = action_id.strip_prefix("open_port::") {
            return Ok(ActionOutcome::OpenExternalUrl(url.to_string()));
        }
        if let Some(url) = action_id.strip_prefix("copy_port::") {
            return Ok(ActionOutcome::CopyToClipboard(url.to_string()));
        }
        if let Some(dir) = action_id.strip_prefix("open_cwd::") {
            return Ok(ActionOutcome::OpenExternalUrl(dir.to_string()));
        }
        if let Some(pid_str) = action_id.strip_prefix("kill_tree::") {
            let pid: u32 = pid_str
                .parse()
                .map_err(|_| ModuleError::InvalidPayload(format!("无效 PID: {pid_str}")))?;
            let killed = terminate_process_tree(pid).map_err(ModuleError::Execution)?;
            self.invalidate_cache();
            return Ok(ActionOutcome::StatusHint(format!(
                "已结束进程树（{killed} 个进程，PID {pid}）"
            )));
        }
        if action_id == "refresh" {
            let count = self.snapshot(true).len();
            return Ok(ActionOutcome::StatusHint(format!(
                "已刷新进程列表（{count} 项）"
            )));
        }
        Err(ModuleError::InvalidPayload(format!(
            "未知进程动作: {action_id}"
        )))
    }
}

fn matches_filter(entry: &ProcEntry, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    if entry.ports.iter().any(|p| p.to_string().contains(filter)) {
        return true;
    }
    entry.pid.to_string() == filter
        || entry.name.to_ascii_lowercase().contains(filter)
        || entry.display_name.to_ascii_lowercase().contains(filter)
        || entry.cmd_line.to_ascii_lowercase().contains(filter)
        || entry
            .cwd
            .as_deref()
            .is_some_and(|c| c.to_ascii_lowercase().contains(filter))
}

fn build_proc_hit(module_id: &str, entry: &ProcEntry, boosted: bool) -> QueryHit {
    let primary_port = entry.ports.first().copied();
    let title = if let Some(port) = primary_port {
        format!(":{port} · {}", entry.display_name)
    } else {
        entry.display_name.clone()
    };

    let mut meta_parts = vec![format!("PID {}", entry.pid)];
    if entry.ports.len() > 1 {
        let extras: Vec<String> = entry.ports.iter().skip(1).map(|p| format!(":{p}")).collect();
        meta_parts.push(format!("另监听 {}", extras.join(",")));
    }
    meta_parts.push(format!("{:.0} MB", entry.memory_mb));
    if let Some(cwd) = &entry.cwd {
        meta_parts.push(shorten_home(cwd));
    }
    if entry.is_orphan {
        meta_parts.push("孤儿进程".into());
    }

    let localhost_url = primary_port.map(|p| format!("http://localhost:{p}"));
    let primary_action = if let Some(url) = &localhost_url {
        Action {
            id: format!("open_port::{url}"),
            label: "打开 localhost".into(),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        }
    } else if entry.killable {
        Action {
            id: format!("kill_tree::{}", entry.pid),
            label: "结束进程树".into(),
            icon: "trash".into(),
            shortcut: None,
            requires_confirmation: true,
        }
    } else {
        Action {
            id: "refresh".into(),
            label: "刷新列表".into(),
            icon: "refresh".into(),
            shortcut: None,
            requires_confirmation: false,
        }
    };

    let mut secondary_actions = Vec::new();
    if let Some(url) = &localhost_url {
        secondary_actions.push(Action {
            id: format!("copy_port::{url}"),
            label: "复制地址".into(),
            icon: "copy".into(),
            shortcut: None,
            requires_confirmation: false,
        });
    }
    if let Some(cwd) = &entry.cwd {
        secondary_actions.push(Action {
            id: format!("open_cwd::{cwd}"),
            label: "打开目录".into(),
            icon: "folder".into(),
            shortcut: None,
            requires_confirmation: false,
        });
    }
    if entry.killable && localhost_url.is_some() {
        secondary_actions.push(Action {
            id: format!("kill_tree::{}", entry.pid),
            label: "结束进程树".into(),
            icon: "trash".into(),
            shortcut: None,
            requires_confirmation: true,
        });
    }

    let base_score = if boosted {
        920
    } else if primary_port.is_some() {
        860
    } else {
        760
    };

    QueryHit {
        module_id: module_id.into(),
        id: format!("proc.{}", entry.pid),
        icon: "terminal".into(),
        icon_image: None,
        title,
        meta: Some(meta_parts.join(" · ")),
        inline_answer: primary_port.map(|p| format!("http://localhost:{p}")),
        score: base_score,
        signal: if entry.is_orphan {
            RowSignal::Warn
        } else if primary_port.is_some() {
            RowSignal::Ok
        } else {
            RowSignal::None
        },
        primary_action,
        secondary_actions,
    }
}

/// 扫描当前系统的开发进程与 TCP 监听端口（纯 Rust 原生 API，无外部子进程）。
pub fn scan_dev_processes() -> Vec<ProcEntry> {
    let mut ports_by_pid: BTreeMap<u32, Vec<u16>> = BTreeMap::new();
    if let Ok(list) = listeners::get_all() {
        for item in list {
            if item.protocol != Protocol::TCP {
                continue;
            }
            let pid = item.process.pid;
            let port = item.socket.port();
            if pid <= 1 || port == 0 {
                continue;
            }
            let ports = ports_by_pid.entry(pid).or_default();
            if !ports.contains(&port) {
                ports.push(port);
            }
        }
    }
    for ports in ports_by_pid.values_mut() {
        ports.sort_unstable();
    }

    let Ok(mut sys) = System::new() else {
        return Vec::new();
    };
    let refresh_kind = ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_exe(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_cwd(sysinfo::UpdateKind::OnlyIfNotSet);
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh_kind);

    let self_pid = std::process::id();
    let ppid_map: HashMap<u32, u32> = sys
        .processes()
        .iter()
        .filter_map(|(pid, proc_)| Some((pid.as_u32(), proc_.parent()?.as_u32())))
        .collect();

    // 预计算监听进程的祖先集合，避免 `bun run dev -> next dev -> next-server` 重复展示外层包装进程。
    let mut ancestors_of_listeners: HashSet<u32> = HashSet::new();
    for &listener_pid in ports_by_pid.keys() {
        let mut cursor = ppid_map.get(&listener_pid).copied();
        for _ in 0..32 {
            let Some(parent) = cursor else { break };
            if parent <= 1 || !ancestors_of_listeners.insert(parent) {
                break;
            }
            cursor = ppid_map.get(&parent).copied();
        }
    }

    let mut entries = Vec::new();
    for (pid_obj, proc_) in sys.processes() {
        let pid = pid_obj.as_u32();
        if pid <= 1 || pid == self_pid || proc_.status() == ProcessStatus::Zombie {
            continue;
        }
        let name = proc_.name().to_string_lossy().to_string();
        let exe_path = proc_
            .exe()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
        let cmd_line = proc_
            .cmd()
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ");
        let cwd = proc_.cwd().map(|p| p.to_string_lossy().to_string());
        let ppid = proc_.parent().map(|p| p.as_u32());
        let ports = ports_by_pid.get(&pid).cloned().unwrap_or_default();
        let memory_mb = proc_.memory() as f64 / (1024.0 * 1024.0);
        let cpu_percent = proc_.cpu_usage();
        let forbidden = is_forbidden_process(&name, &exe_path, &cmd_line);
        let is_orphan = ppid == Some(1) && ports.is_empty() && is_orphan_dev_binary(&name);
        let is_heavy = memory_mb >= 512.0;
        let has_listening_descendant = ancestors_of_listeners.contains(&pid);

        if forbidden {
            continue;
        }
        let has_port = !ports.is_empty();
        if !has_port && !is_orphan && !is_heavy {
            continue;
        }
        if !has_port && has_listening_descendant {
            continue;
        }
        if !has_port && !is_dev_runtime(&name, &cmd_line) {
            continue;
        }

        let display_name = friendly_display_name(&name, &cmd_line, cwd.as_deref());
        entries.push(ProcEntry {
            pid,
            ppid,
            name,
            display_name,
            exe_path,
            cwd,
            cmd_line,
            ports,
            memory_mb,
            cpu_percent,
            is_orphan,
            killable: true,
        });
    }

    // 稳定确定性排序：有监听端口优先（按端口升序），其次孤儿/高占用，最后按名称与 PID。
    entries.sort_by(|a, b| {
        let a_has_port = !a.ports.is_empty();
        let b_has_port = !b.ports.is_empty();
        b_has_port
            .cmp(&a_has_port)
            .then_with(|| {
                let ap = a.ports.first().copied().unwrap_or(u16::MAX);
                let bp = b.ports.first().copied().unwrap_or(u16::MAX);
                ap.cmp(&bp)
            })
            .then_with(|| b.is_orphan.cmp(&a.is_orphan))
            .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    entries
}

/// 跨平台安全结束进程树：先叶节点后根节点发送温和终止（TERM），等待 800ms 后对存活进程强杀（KILL）。
pub fn terminate_process_tree(target_pid: u32) -> Result<usize, String> {
    let self_pid = std::process::id();
    if target_pid <= 1 || target_pid == self_pid {
        return Err("拒绝终止系统核心进程或桌角自身".into());
    }

    let mut sys = System::new().map_err(|e| format!("初始化进程监控失败: {e}"))?;
    let kind = ProcessRefreshKind::nothing()
        .with_cmd(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_exe(sysinfo::UpdateKind::OnlyIfNotSet);
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind);

    let root = Pid::from_u32(target_pid);
    let Some(root_proc) = sys.process(root) else {
        return Err(format!("未找到 PID {target_pid}"));
    };
    let root_name = root_proc.name().to_string_lossy().to_string();
    let root_exe = root_proc
        .exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let root_cmd = root_proc
        .cmd()
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(" ");
    if is_forbidden_process(&root_name, &root_exe, &root_cmd) {
        return Err(format!("拒绝终止受保护的系统或桌面进程：{root_name}"));
    }

    let targets = collect_descendants_leaf_first(&sys, target_pid, self_pid);
    let mut terminated = 0usize;

    for &pid in &targets {
        if let Some(p) = sys.process(Pid::from_u32(pid)) {
            if p.status() == ProcessStatus::Zombie {
                continue;
            }
            let sent = p.kill_with(Signal::Term).unwrap_or_else(|| p.kill());
            if sent {
                terminated += 1;
            }
        }
    }

    // 温和等待退出，避免僵尸进程误判为未退出。
    let deadline = Instant::now() + TERM_WAIT_TIMEOUT;
    let target_pids: Vec<Pid> = targets.iter().map(|&p| Pid::from_u32(p)).collect();
    while Instant::now() < deadline {
        thread::sleep(TERM_POLL_INTERVAL);
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&target_pids),
            true,
            ProcessRefreshKind::nothing(),
        );
        let any_alive = target_pids.iter().any(|pid| {
            sys.process(*pid)
                .is_some_and(|p| p.status() != ProcessStatus::Zombie)
        });
        if !any_alive {
            return Ok(terminated.max(1));
        }
    }

    for &pid in &target_pids {
        if let Some(p) = sys.process(pid)
            && p.status() != ProcessStatus::Zombie
        {
            p.kill();
        }
    }
    Ok(terminated.max(1))
}

fn collect_descendants_leaf_first(sys: &System, root_pid: u32, self_pid: u32) -> Vec<u32> {
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for (pid, proc_) in sys.processes() {
        let pid_u32 = pid.as_u32();
        if pid_u32 <= 1 || pid_u32 == self_pid {
            continue;
        }
        if let Some(parent) = proc_.parent() {
            children_map
                .entry(parent.as_u32())
                .or_default()
                .push(pid_u32);
        }
    }

    let mut ordered = Vec::new();
    let mut visited = HashSet::new();
    fn visit(
        pid: u32,
        children_map: &HashMap<u32, Vec<u32>>,
        visited: &mut HashSet<u32>,
        ordered: &mut Vec<u32>,
    ) {
        if !visited.insert(pid) {
            return;
        }
        if let Some(children) = children_map.get(&pid) {
            for &child in children {
                visit(child, children_map, visited, ordered);
            }
        }
        ordered.push(pid);
    }

    visit(root_pid, &children_map, &mut visited, &mut ordered);
    ordered
}

/// 跨平台系统/桌面核心进程保护名单（macOS + Windows 双端覆盖）。
pub fn is_forbidden_process(name: &str, exe_path: &str, cmd_line: &str) -> bool {
    let lower_name = name.to_ascii_lowercase();
    let lower_exe = exe_path.to_ascii_lowercase();
    let lower_cmd = cmd_line.to_ascii_lowercase();

    const FORBIDDEN_NAMES: &[&str] = &[
        // macOS 系统与桌面关键进程
        "kernel_task",
        "launchd",
        "windowserver",
        "finder",
        "dock",
        "systemuiserver",
        "controlcenter",
        "notificationcenter",
        "loginwindow",
        "mds",
        "spotlight",
        "bluetoothd",
        "coreaudiod",
        "sshd",
        // Windows 系统与桌面关键进程
        "system",
        "smss.exe",
        "csrss.exe",
        "wininit.exe",
        "services.exe",
        "lsass.exe",
        "svchost.exe",
        "winlogon.exe",
        "explorer.exe",
        "dwm.exe",
        "fontdrvhost.exe",
        "ctfmon.exe",
        "searchhost.exe",
        "sihost.exe",
        // 桌角自身
        "nookim-app",
        "nookim-app.exe",
        "nookim",
        "nookim.exe",
    ];
    if FORBIDDEN_NAMES.contains(&lower_name.as_str()) {
        return true;
    }

    #[cfg(target_os = "macos")]
    {
        if lower_exe.starts_with("/system/") || lower_exe.starts_with("/usr/libexec/") {
            return true;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if lower_exe.contains("\\windows\\system32\\") && !is_dev_runtime(&lower_name, &lower_cmd) {
            return true;
        }
    }

    // 保护常见桌面 GUI 应用，除非明确在跑开发服务器。
    if lower_exe.contains(".app/contents/macos/") && !is_dev_runtime(&lower_name, &lower_cmd) {
        return true;
    }
    false
}

fn is_dev_runtime(name: &str, cmd_line: &str) -> bool {
    let n = name.to_ascii_lowercase();
    let c = cmd_line.to_ascii_lowercase();
    const RUNTIMES: &[&str] = &[
        "node",
        "node.exe",
        "bun",
        "bun.exe",
        "deno",
        "deno.exe",
        "python",
        "python3",
        "python.exe",
        "ruby",
        "go",
        "cargo",
        "rustc",
        "java",
        "java.exe",
        "esbuild",
        "vite",
        "next-server",
        "webpack",
        "tsx",
        "uvicorn",
        "gunicorn",
        "php",
        "postgres",
        "redis-server",
        "nginx",
    ];
    if RUNTIMES.iter().any(|r| n == *r || n.starts_with("python3.")) {
        return true;
    }
    const MARKERS: &[&str] = &[
        "next-server",
        "vite",
        "astro",
        "webpack",
        "uvicorn",
        "run dev",
        "server.ts",
        "server.js",
    ];
    MARKERS.iter().any(|m| c.contains(m))
}

fn is_orphan_dev_binary(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(
        n.as_str(),
        "esbuild"
            | "vite"
            | "next-server"
            | "webpack"
            | "tsc"
            | "tsx"
            | "nodemon"
            | "ts-node"
            | "turbopack"
    )
}

fn friendly_display_name(name: &str, cmd_line: &str, cwd: Option<&str>) -> String {
    if let Some(dir) = cwd
        && let Some(folder) = PathBuf::from(dir).file_name().and_then(|s| s.to_str())
        && !folder.is_empty()
        && folder != "/"
        && folder != "看板"
    {
        let short_name = name
            .strip_suffix(".exe")
            .unwrap_or(name);
        return format!("{folder} ({short_name})");
    }
    if cmd_line.contains("next-server") {
        return "Next.js 开发服务".into();
    }
    if cmd_line.contains("astro") {
        return "Astro 开发服务".into();
    }
    if cmd_line.contains("vite") {
        return "Vite 开发服务".into();
    }
    name.to_string()
}

fn shorten_home(path: &str) -> String {
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE"))
        && !home.is_empty()
        && path.starts_with(&home)
    {
        return format!("~{}", &path[home.len()..]);
    }
    path.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forbidden_process_blocks_core_macos_and_windows_binaries() {
        assert!(is_forbidden_process("WindowServer", "", ""));
        assert!(is_forbidden_process("explorer.exe", "", ""));
        assert!(is_forbidden_process("nookim-app", "", ""));
        assert!(is_forbidden_process(
            "Finder",
            "/System/Library/CoreServices/Finder.app/Contents/MacOS/Finder",
            ""
        ));
        assert!(!is_forbidden_process("node", "/opt/homebrew/bin/node", "vite"));
        assert!(!is_forbidden_process("bun", "/Users/a/.bun/bin/bun", "server.ts"));
    }

    #[test]
    fn filter_matches_port_name_and_cwd() {
        let entry = ProcEntry {
            pid: 4242,
            ppid: Some(100),
            name: "bun".into(),
            display_name: "my-app (bun)".into(),
            exe_path: "/Users/dev/.bun/bin/bun".into(),
            cwd: Some("/Users/dev/projects/my-app".into()),
            cmd_line: "bun run dev".into(),
            ports: vec![3010],
            memory_mb: 120.0,
            cpu_percent: 0.5,
            is_orphan: false,
            killable: true,
        };
        assert!(matches_filter(&entry, ""));
        assert!(matches_filter(&entry, "3010"));
        assert!(matches_filter(&entry, "my-app"));
        assert!(matches_filter(&entry, "4242"));
        assert!(!matches_filter(&entry, "9999"));
    }
}
