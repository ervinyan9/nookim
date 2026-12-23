use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};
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
const HEAVY_MEMORY_MB: f64 = 200.0;
const DEV_HEAVY_MEMORY_MB: f64 = 512.0;
const MAX_SCOPE_HITS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcQueryMode {
    Default,
    Heavy,
    All,
    Kill,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedProcQuery {
    mode: ProcQueryMode,
    filter: String,
    port_only_prefix: bool,
}

/// 单个进程快照（纯跨平台数据结构）。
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
    pub is_dev: bool,
    pub has_listening_descendant: bool,
    pub killable: bool,
}

#[derive(Default)]
struct ProcCache {
    fetched_at: Option<Instant>,
    entries: Vec<ProcEntry>,
}

/// 进程快照只读共享句柄，供壳层主从详情面板零系统调用读取完整端口、目录与启动命令。
#[derive(Clone, Default)]
pub struct ProcHandle {
    cache: Arc<Mutex<ProcCache>>,
}

impl ProcHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn entry_by_pid(&self, pid: u32) -> Option<ProcEntry> {
        let guard = self.cache.lock().ok()?;
        guard.entries.iter().find(|e| e.pid == pid).cloned()
    }
}

/// 跨平台按需进程与端口管理模块（macOS & Windows 双端一致，零后台轮询，零外部命令行依赖）。
pub struct ProcModule {
    manifest: ModuleManifest,
    cache: Arc<Mutex<ProcCache>>,
}

impl Default for ProcModule {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcModule {
    pub fn new() -> Self {
        Self::new_with_handle().0
    }

    pub fn new_with_handle() -> (Self, ProcHandle) {
        let handle = ProcHandle::new();
        let module = Self {
            manifest: ModuleManifest {
                id: "builtin.proc",
                name: "进程",
                icon: "terminal",
                triggers: &["proc", "port", "kill", "进程", "端口"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            cache: handle.cache.clone(),
        };
        (module, handle)
    }

    fn snapshot(&self, force_refresh: bool) -> Vec<ProcEntry> {
        if let Ok(cache) = self.cache.lock()
            && !force_refresh
            && let Some(ts) = cache.fetched_at
            && ts.elapsed() < SNAPSHOT_TTL
        {
            return cache.entries.clone();
        }
        let entries = scan_all_processes();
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
        let Some(parsed) = parse_trigger_query(&input.raw_input) else {
            return Vec::new();
        };

        let entries = self.snapshot(false);
        let mut filtered = filter_and_sort_entries(entries, &parsed);
        let kill_intent = parsed.mode == ProcQueryMode::Kill;
        let boosted = !parsed.filter.is_empty();
        let mut hits = Vec::with_capacity(filtered.len().min(MAX_SCOPE_HITS));
        for entry in filtered.drain(..).take(MAX_SCOPE_HITS) {
            hits.push(build_proc_hit(
                self.manifest.id,
                &entry,
                boosted,
                kill_intent,
            ));
        }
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

fn parse_trigger_query(raw: &str) -> Option<ParsedProcQuery> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(port_part) = trimmed.strip_prefix(':') {
        return ((1..=5).contains(&port_part.len())
            && port_part.bytes().all(|b| b.is_ascii_digit()))
        .then(|| ParsedProcQuery {
            mode: ProcQueryMode::Default,
            filter: port_part.to_string(),
            port_only_prefix: true,
        });
    }

    let (head, rest) = match trimmed.split_once(char::is_whitespace) {
        Some((h, r)) => (h, r.trim().to_ascii_lowercase()),
        None => (trimmed, String::new()),
    };

    let head_lower = head.to_ascii_lowercase();
    let is_kill = head_lower == "kill";
    let is_prefix = is_kill
        || matches!(head_lower.as_str(), "proc" | "port" | "进程" | "端口");
    if !is_prefix {
        return None;
    }

    if is_kill {
        return Some(ParsedProcQuery {
            mode: ProcQueryMode::Kill,
            filter: rest,
            port_only_prefix: false,
        });
    }

    let (mode, filter) = if let Some(after) = rest.strip_prefix("@heavy") {
        let after = after.trim().to_string();
        if after.is_empty() || rest == "@heavy" {
            (ProcQueryMode::Heavy, after)
        } else if rest.chars().nth("@heavy".len()).is_some_and(char::is_whitespace) {
            (ProcQueryMode::Heavy, after)
        } else {
            (ProcQueryMode::Default, rest)
        }
    } else if let Some(after) = rest.strip_prefix("@all") {
        let after = after.trim().to_string();
        if after.is_empty() || rest == "@all" {
            (ProcQueryMode::All, after)
        } else if rest.chars().nth("@all".len()).is_some_and(char::is_whitespace) {
            (ProcQueryMode::All, after)
        } else {
            (ProcQueryMode::Default, rest)
        }
    } else {
        (ProcQueryMode::Default, rest)
    };

    Some(ParsedProcQuery {
        mode,
        filter,
        port_only_prefix: false,
    })
}

#[cfg(test)]
fn parse_trigger_filter(raw: &str) -> Option<String> {
    parse_trigger_query(raw).map(|q| q.filter)
}

fn is_dev_focused_entry(entry: &ProcEntry) -> bool {
    let has_port = !entry.ports.is_empty();
    let is_heavy = entry.memory_mb >= DEV_HEAVY_MEMORY_MB;
    if !has_port && !entry.is_orphan && !is_heavy {
        return false;
    }
    if !has_port && entry.has_listening_descendant {
        return false;
    }
    has_port || entry.is_dev
}

fn filter_and_sort_entries(entries: Vec<ProcEntry>, parsed: &ParsedProcQuery) -> Vec<ProcEntry> {
    let mut out: Vec<ProcEntry> = entries
        .into_iter()
        .filter(|entry| {
            let scope_ok = match parsed.mode {
                ProcQueryMode::Default => {
                    if parsed.port_only_prefix {
                        !entry.ports.is_empty()
                    } else if parsed.filter.is_empty() {
                        is_dev_focused_entry(entry)
                    } else {
                        !entry.has_listening_descendant || !entry.ports.is_empty()
                    }
                }
                ProcQueryMode::Heavy => entry.memory_mb >= HEAVY_MEMORY_MB,
                ProcQueryMode::All => true,
                ProcQueryMode::Kill => !entry.has_listening_descendant || !entry.ports.is_empty(),
            };
            scope_ok && matches_filter(entry, &parsed.filter)
        })
        .collect();

    let filter = parsed.filter.as_str();
    match parsed.mode {
        ProcQueryMode::Heavy => {
            out.sort_by(|a, b| {
                b.memory_mb
                    .total_cmp(&a.memory_mb)
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
        }
        ProcQueryMode::All => {
            out.sort_by(|a, b| {
                let a_has_port = !a.ports.is_empty();
                let b_has_port = !b.ports.is_empty();
                b_has_port
                    .cmp(&a_has_port)
                    .then_with(|| {
                        if a_has_port && b_has_port {
                            let ap = a.ports.first().copied().unwrap_or(u16::MAX);
                            let bp = b.ports.first().copied().unwrap_or(u16::MAX);
                            ap.cmp(&bp)
                        } else {
                            b.memory_mb.total_cmp(&a.memory_mb)
                        }
                    })
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
        }
        ProcQueryMode::Default | ProcQueryMode::Kill => {
            out.sort_by(|a, b| {
                let a_exact_port =
                    !filter.is_empty() && a.ports.iter().any(|p| p.to_string() == filter);
                let b_exact_port =
                    !filter.is_empty() && b.ports.iter().any(|p| p.to_string() == filter);
                let a_has_port = !a.ports.is_empty();
                let b_has_port = !b.ports.is_empty();
                b_exact_port
                    .cmp(&a_exact_port)
                    .then_with(|| b_has_port.cmp(&a_has_port))
                    .then_with(|| {
                        if a_has_port && b_has_port {
                            let ap = a.ports.first().copied().unwrap_or(u16::MAX);
                            let bp = b.ports.first().copied().unwrap_or(u16::MAX);
                            ap.cmp(&bp)
                        } else {
                            b.is_orphan
                                .cmp(&a.is_orphan)
                                .then_with(|| b.memory_mb.total_cmp(&a.memory_mb))
                        }
                    })
                    .then_with(|| a.display_name.to_lowercase().cmp(&b.display_name.to_lowercase()))
                    .then_with(|| a.pid.cmp(&b.pid))
            });
        }
    }
    out
}

fn is_likely_web_port(name: &str, cmd_line: &str, port: u16) -> bool {
    const NON_HTTP_PORTS: &[u16] = &[
        22, 53, 1433, 1521, 2379, 2380, 3306, 3307, 4222, 5432, 5433, 5672, 6379, 6380, 9042,
        9092, 11211, 27017, 27018, 27019,
    ];
    if NON_HTTP_PORTS.contains(&port) {
        return false;
    }
    let n = name.to_ascii_lowercase();
    let c = cmd_line.to_ascii_lowercase();
    const NON_HTTP_SERVICES: &[&str] = &[
        "postgres",
        "postgresql",
        "redis-server",
        "mysqld",
        "mariadbd",
        "mongod",
        "memcached",
        "rabbitmq-server",
        "beam.smp",
        "etcd",
        "sqlservr",
        "oracle",
        "ssh",
        "sshd",
        "frpc",
        "frps",
        "uuyc-mux",
        "language_server",
        "dnsmasq",
    ];
    !NON_HTTP_SERVICES.iter().any(|svc| {
        n == *svc
            || n.strip_suffix(".exe") == Some(*svc)
            || c.contains(svc)
    })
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

pub fn is_web_entry(entry: &ProcEntry, port: u16) -> bool {
    is_likely_web_port(&entry.name, &entry.cmd_line, port)
}

pub fn format_memory_mb(memory_mb: f64) -> String {
    if memory_mb >= 1024.0 {
        format!("{:.1} GB", memory_mb / 1024.0)
    } else if memory_mb >= 1.0 {
        format!("{memory_mb:.0} MB")
    } else {
        "<1 MB".into()
    }
}

pub fn shorten_home_text(raw: &str) -> String {
    if let Ok(home) = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")) {
        let h = home.trim_end_matches(['/', '\\']);
        if !h.is_empty() && raw.contains(h) {
            return raw.replace(h, "~");
        }
    }
    raw.to_string()
}

fn classify_proc_icon(entry: &ProcEntry, is_web: bool) -> &'static str {
    if is_web {
        return "web";
    }
    let n = entry.name.to_ascii_lowercase();
    let base = n.strip_suffix(".exe").unwrap_or(&n);
    const DATA_SERVICES: &[&str] = &[
        "postgres",
        "postgresql",
        "redis",
        "redis-server",
        "mysqld",
        "mariadbd",
        "mongod",
        "memcached",
        "etcd",
        "sqlservr",
        "oracle",
        "clickhouse",
        "minio",
    ];
    if DATA_SERVICES.contains(&base) {
        return "layers";
    }
    const NET_SERVICES: &[&str] = &[
        "ssh",
        "sshd",
        "frpc",
        "frps",
        "cloudflared",
        "ngrok",
        "tailscale",
        "uuyc-mux",
        "nginx",
        "caddy",
        "envoy",
        "haproxy",
        "traefik",
        "xray",
        "sing-box",
        "clash",
        "mihomo",
    ];
    if NET_SERVICES.contains(&base) {
        return "link";
    }
    const DEV_TOOLS: &[&str] = &[
        "process-compose",
        "language_server",
        "rust-analyzer",
        "gopls",
        "pyright",
        "tsserver",
        "agy",
        "docker",
        "orbstack",
        "containerd",
    ];
    if entry.is_dev || DEV_TOOLS.contains(&base) || base.contains("language_server") {
        return "code";
    }
    "laptop"
}

fn build_proc_hit(
    module_id: &str,
    entry: &ProcEntry,
    boosted: bool,
    kill_intent: bool,
) -> QueryHit {
    let primary_port = entry.ports.first().copied();
    let title = if let Some(port) = primary_port {
        format!(":{port} · {}", entry.display_name)
    } else {
        entry.display_name.clone()
    };

    let mut meta_parts = vec![format!("PID {}", entry.pid)];
    if entry.ports.len() > 1 {
        meta_parts.push(format!("+{} 端口", entry.ports.len() - 1));
    }
    meta_parts.push(format_memory_mb(entry.memory_mb));
    if entry.is_orphan {
        meta_parts.push("孤儿".into());
    }

    let is_web = primary_port.is_some_and(|p| is_likely_web_port(&entry.name, &entry.cmd_line, p));
    let icon_key = classify_proc_icon(entry, is_web);
    let localhost_url = primary_port.filter(|_| is_web).map(|p| format!("http://localhost:{p}"));
    let copy_addr = primary_port.map(|p| {
        if is_web {
            format!("http://localhost:{p}")
        } else {
            format!("localhost:{p}")
        }
    });

    let kill_action = Action {
        id: format!("kill_tree::{}", entry.pid),
        label: "结束进程树".into(),
        icon: "trash".into(),
        shortcut: None,
        requires_confirmation: true,
    };

    let primary_action = if kill_intent {
        if entry.killable {
            kill_action.clone()
        } else {
            Action {
                id: "refresh".into(),
                label: "刷新列表".into(),
                icon: "refresh".into(),
                shortcut: None,
                requires_confirmation: false,
            }
        }
    } else if let Some(url) = &localhost_url {
        Action {
            id: format!("open_port::{url}"),
            label: "打开 localhost".into(),
            icon: "web".into(),
            shortcut: None,
            requires_confirmation: false,
        }
    } else if entry.killable {
        kill_action.clone()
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
    if kill_intent {
        if let Some(url) = &localhost_url {
            secondary_actions.push(Action {
                id: format!("open_port::{url}"),
                label: "打开 localhost".into(),
                icon: "web".into(),
                shortcut: None,
                requires_confirmation: false,
            });
        }
    } else if entry.killable && localhost_url.is_some() {
        secondary_actions.push(kill_action);
    }
    if let Some(addr) = &copy_addr {
        secondary_actions.push(Action {
            id: format!("copy_port::{addr}"),
            label: if is_web {
                "复制地址".into()
            } else {
                "复制主机端口".into()
            },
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
        icon: icon_key.into(),
        icon_image: None,
        title,
        meta: Some(meta_parts.join(" · ")),
        inline_answer: localhost_url,
        score: base_score,
        signal: if entry.is_orphan {
            RowSignal::Warn
        } else {
            RowSignal::None
        },
        primary_action,
        secondary_actions,
    }
}

/// 扫描当前系统的全部非受保护进程与 TCP 监听端口（纯 Rust 原生 API，无外部子进程）。
pub fn scan_all_processes() -> Vec<ProcEntry> {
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
        if forbidden {
            continue;
        }
        let is_orphan = ppid == Some(1) && ports.is_empty() && is_orphan_dev_binary(&name);
        let is_dev = is_dev_runtime(&name, &cmd_line);
        let has_listening_descendant = ancestors_of_listeners.contains(&pid);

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
            is_dev,
            has_listening_descendant,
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

/// 扫描当前系统的开发进程与 TCP 监听端口（纯 Rust 原生 API，无外部子进程）。
pub fn scan_dev_processes() -> Vec<ProcEntry> {
    scan_all_processes()
        .into_iter()
        .filter(is_dev_focused_entry)
        .collect()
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
    let short_name = name.strip_suffix(".exe").unwrap_or(name);
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    friendly_display_name_with_home(short_name, cmd_line, cwd, home.as_deref())
}

fn friendly_display_name_with_home(
    short_name: &str,
    cmd_line: &str,
    cwd: Option<&str>,
    home: Option<&str>,
) -> String {
    if let Some(raw_dir) = cwd {
        let trimmed = raw_dir.trim().trim_end_matches(['/', '\\']);
        let is_home = home
            .map(|h| h.trim_end_matches(['/', '\\']))
            .is_some_and(|h| !h.is_empty() && trimmed.eq_ignore_ascii_case(h));
        let lower_dir = trimmed.to_ascii_lowercase();
        let is_system_root = trimmed.is_empty()
            || trimmed.len() <= 3 && trimmed.ends_with(':')
            || matches!(
                lower_dir.as_str(),
                "/tmp"
                    | "/private/tmp"
                    | "/var"
                    | "/var/empty"
                    | "/private/var"
                    | "/etc"
                    | "/usr"
                    | "/bin"
                    | "/sbin"
                    | "c:\\windows"
                    | "c:\\windows\\system32"
            );

        if !is_home && !is_system_root {
            let parts: Vec<&str> = trimmed
                .split(['/', '\\'])
                .filter(|s| !s.is_empty() && !s.ends_with(':'))
                .collect();

            // 若工作目录位于 macOS `.app/Contents/...` 包内，提取宿主 `.app` 名称而非 `MacOS` / `Resources`。
            if let Some(app_seg) = parts
                .iter()
                .rev()
                .find(|seg| seg.to_ascii_lowercase().ends_with(".app"))
            {
                let app_name = &app_seg[..app_seg.len() - 4];
                if !app_name.is_empty() {
                    if app_name.eq_ignore_ascii_case(short_name) {
                        return short_name.to_string();
                    }
                    return format!("{app_name} ({short_name})");
                }
            }

            if let Some(&leaf) = parts.last() {
                let home_leaf = home
                    .and_then(|h| {
                        h.trim_end_matches(['/', '\\'])
                            .rsplit(['/', '\\'])
                            .next()
                    })
                    .unwrap_or("");
                let is_meaningful_ancestor = |seg: &str| {
                    let l = seg.to_ascii_lowercase();
                    !seg.is_empty()
                        && !seg.eq_ignore_ascii_case(home_leaf)
                        && !matches!(
                            l.as_str(),
                            "users"
                                | "home"
                                | "projects"
                                | "repos"
                                | "workspace"
                                | "workspaces"
                                | "code"
                                | "dev"
                                | "src"
                                | "var"
                                | "opt"
                                | "usr"
                                | "library"
                                | "application support"
                                | "containers"
                                | "group containers"
                                | "appdata"
                                | "local"
                                | "roaming"
                        )
                };

                let leaf_lower = leaf.to_ascii_lowercase();
                let is_generic_sub = matches!(
                    leaf_lower.as_str(),
                    "web"
                        | "app"
                        | "server"
                        | "client"
                        | "api"
                        | "frontend"
                        | "backend"
                        | "admin"
                        | "docs"
                        | "site"
                        | "worker"
                );
                let is_container_leaf = matches!(
                    leaf_lower.as_str(),
                    "data" | "bin" | "sbin" | "libexec" | "dist" | "build" | "macos" | "resources"
                );
                let is_monorepo_bucket = |seg: &str| {
                    matches!(
                        seg.to_ascii_lowercase().as_str(),
                        "apps" | "packages" | "services" | "crates" | "modules"
                    )
                };

                let label: Option<String> = if is_container_leaf {
                    parts
                        .iter()
                        .rev()
                        .skip(1)
                        .copied()
                        .find(|seg| is_meaningful_ancestor(seg) && !is_monorepo_bucket(seg))
                        .map(str::to_string)
                } else if is_generic_sub && parts.len() >= 2 {
                    let parent = parts[parts.len() - 2];
                    if is_monorepo_bucket(parent) {
                        if let Some(&gp) = parts.get(parts.len() - 3)
                            && is_meaningful_ancestor(gp)
                        {
                            Some(format!("{gp}/{leaf}"))
                        } else {
                            Some(leaf.to_string())
                        }
                    } else if is_meaningful_ancestor(parent) {
                        Some(format!("{parent}/{leaf}"))
                    } else {
                        Some(leaf.to_string())
                    }
                } else if matches!(
                    leaf_lower.as_str(),
                    "projects" | "repos" | "workspace" | "workspaces" | "desktop" | "downloads"
                ) {
                    None
                } else {
                    Some(leaf.to_string())
                };

                if let Some(lbl) = label {
                    if lbl.eq_ignore_ascii_case(short_name) {
                        return short_name.to_string();
                    }
                    return format!("{lbl} ({short_name})");
                }
            }
        }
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
    short_name.to_string()
}

#[cfg(test)]
fn short_project_tail(path: &str) -> String {
    let shortened = shorten_home(path);
    let chars: Vec<char> = shortened.chars().collect();
    if chars.len() <= 22 {
        return shortened;
    }
    let sep = if shortened.contains('\\') { '\\' } else { '/' };
    let parts: Vec<&str> = shortened
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(last) = parts.last() {
        let candidate = if parts.len() >= 2 {
            format!("…{sep}{}{sep}{last}", parts[parts.len() - 2])
        } else {
            (*last).to_string()
        };
        if candidate.chars().count() <= 24 {
            return candidate;
        }
        return last.to_string();
    }
    shortened
}

#[cfg(test)]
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
    fn bare_digits_do_not_trigger_query() {
        let module = ProcModule::new();
        for input in ["", "   ", "10", "100", "3010", "80", "65535"] {
            assert_eq!(parse_trigger_filter(input), None, "input={input:?}");
            let hits = module.query(&QueryContext {
                raw_input: input.into(),
                clipboard: None,
            });
            assert!(hits.is_empty(), "expected empty hits for {input:?}");
        }
    }

    #[test]
    fn colon_port_trigger_matches_only_one_to_five_ascii_digits() {
        assert_eq!(parse_trigger_filter(":3010").as_deref(), Some("3010"));
        assert_eq!(parse_trigger_filter(":80").as_deref(), Some("80"));
        assert_eq!(parse_trigger_filter("  :3010  ").as_deref(), Some("3010"));
        assert_eq!(parse_trigger_filter(":1").as_deref(), Some("1"));
        assert_eq!(parse_trigger_filter(":65535").as_deref(), Some("65535"));

        for invalid in [":", ":123456", ":abc", ":30a0", ": 3010", ":3010 bun"] {
            assert_eq!(parse_trigger_filter(invalid), None, "invalid={invalid:?}");
        }
    }

    #[test]
    fn explicit_prefix_triggers_match_exact_or_with_whitespace() {
        assert_eq!(parse_trigger_filter("port").as_deref(), Some(""));
        assert_eq!(parse_trigger_filter("port 3010").as_deref(), Some("3010"));
        assert_eq!(parse_trigger_filter("PORT\t80").as_deref(), Some("80"));
        assert_eq!(parse_trigger_filter("proc bun").as_deref(), Some("bun"));
        assert_eq!(parse_trigger_filter("PROC").as_deref(), Some(""));
        assert_eq!(parse_trigger_filter("kill 123").as_deref(), Some("123"));
        assert_eq!(parse_trigger_filter("端口").as_deref(), Some(""));
        assert_eq!(parse_trigger_filter("端口 3010").as_deref(), Some("3010"));
        assert_eq!(parse_trigger_filter("进程").as_deref(), Some(""));
        assert_eq!(parse_trigger_filter("进程 Node").as_deref(), Some("node"));

        for non_match in ["process", "portal 80", "killer 123", "进程列表", "端口占用"] {
            assert_eq!(parse_trigger_filter(non_match), None, "non_match={non_match:?}");
        }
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
            is_dev: true,
            has_listening_descendant: false,
            killable: true,
        };
        assert!(matches_filter(&entry, ""));
        assert!(matches_filter(&entry, "3010"));
        assert!(matches_filter(&entry, "my-app"));
        assert!(matches_filter(&entry, "4242"));
        assert!(!matches_filter(&entry, "9999"));
    }

    #[test]
    fn web_service_detection_excludes_databases_and_infra() {
        assert!(!is_likely_web_port("postgres", "postgres -D /var", 5432));
        assert!(!is_likely_web_port("redis-server", "redis-server *:6379", 6379));
        assert!(!is_likely_web_port("mysqld", "", 3306));
        assert!(!is_likely_web_port("postgres", "", 15432));
        assert!(is_likely_web_port("bun", "bun run dev", 3010));
        assert!(is_likely_web_port("node", "next-server", 3500));
    }

    #[test]
    fn build_proc_hit_picks_safe_primary_action_and_compact_meta() {
        let web = ProcEntry {
            pid: 1001,
            ppid: Some(100),
            name: "bun".into(),
            display_name: "shengfang (bun)".into(),
            exe_path: "/Users/dev/.bun/bin/bun".into(),
            cwd: Some("/Users/dev/projects/shengfang".into()),
            cmd_line: "bun run dev".into(),
            ports: vec![3010, 58283, 58909, 58916],
            memory_mb: 27.0,
            cpu_percent: 0.0,
            is_orphan: false,
            is_dev: true,
            has_listening_descendant: false,
            killable: true,
        };
        let web_hit = build_proc_hit("builtin.proc", &web, false, false);
        assert_eq!(web_hit.primary_action.id, "open_port::http://localhost:3010");
        assert_eq!(web_hit.secondary_actions[0].id, "kill_tree::1001");
        assert!(web_hit.secondary_actions[0].requires_confirmation);
        assert!(web_hit.meta.as_deref().unwrap().contains("+3 端口"));
        assert!(web_hit.meta.as_deref().unwrap().contains("27 MB"));

        let kill_hit = build_proc_hit("builtin.proc", &web, true, true);
        assert_eq!(kill_hit.primary_action.id, "kill_tree::1001");
        assert!(kill_hit.primary_action.requires_confirmation);
        assert_eq!(
            kill_hit.secondary_actions[0].id,
            "open_port::http://localhost:3010"
        );

        let pg = ProcEntry {
            pid: 2334,
            ppid: Some(1),
            name: "postgres".into(),
            display_name: "postgresql@18 (postgres)".into(),
            exe_path: "/opt/homebrew/opt/postgresql@18/bin/postgres".into(),
            cwd: Some("/opt/homebrew/var/postgresql@18".into()),
            cmd_line: "postgres -D /opt/homebrew/var/postgresql@18".into(),
            ports: vec![5432],
            memory_mb: 5.0,
            cpu_percent: 0.0,
            is_orphan: false,
            is_dev: true,
            has_listening_descendant: false,
            killable: true,
        };
        let pg_hit = build_proc_hit("builtin.proc", &pg, false, false);
        assert_eq!(pg_hit.primary_action.id, "kill_tree::2334");
        assert!(pg_hit.primary_action.requires_confirmation);
        assert!(pg_hit.inline_answer.is_none());
        assert_eq!(pg_hit.secondary_actions[0].id, "copy_port::localhost:5432");
    }

    #[test]
    fn scope_modes_parse_heavy_all_and_kill_intents() {
        let heavy = parse_trigger_query("proc @heavy node").unwrap();
        assert_eq!(heavy.mode, ProcQueryMode::Heavy);
        assert_eq!(heavy.filter, "node");

        let all = parse_trigger_query("proc @all").unwrap();
        assert_eq!(all.mode, ProcQueryMode::All);
        assert_eq!(all.filter, "");

        let kill = parse_trigger_query("kill 3010").unwrap();
        assert_eq!(kill.mode, ProcQueryMode::Kill);
        assert_eq!(kill.filter, "3010");

        let port = parse_trigger_query(":3010").unwrap();
        assert_eq!(port.mode, ProcQueryMode::Default);
        assert_eq!(port.filter, "3010");
        assert!(port.port_only_prefix);
    }

    #[test]
    fn default_empty_excludes_non_dev_no_port_while_search_and_all_include_it() {
        let make = |pid: u32, name: &str, ports: Vec<u16>, mem: f64, is_dev: bool| ProcEntry {
            pid,
            ppid: Some(10),
            name: name.into(),
            display_name: name.into(),
            exe_path: String::new(),
            cwd: None,
            cmd_line: name.into(),
            ports,
            memory_mb: mem,
            cpu_percent: 0.0,
            is_orphan: false,
            is_dev,
            has_listening_descendant: false,
            killable: true,
        };
        let entries = vec![
            make(10, "worker-helper", vec![], 240.0, false),
            make(20, "bun", vec![3010], 30.0, true),
        ];

        let def_empty = filter_and_sort_entries(
            entries.clone(),
            &parse_trigger_query("proc").unwrap(),
        );
        assert_eq!(def_empty.len(), 1);
        assert_eq!(def_empty[0].pid, 20);

        let def_search = filter_and_sort_entries(
            entries.clone(),
            &parse_trigger_query("proc worker").unwrap(),
        );
        assert_eq!(def_search.len(), 1);
        assert_eq!(def_search[0].pid, 10);

        let heavy = filter_and_sort_entries(
            entries.clone(),
            &parse_trigger_query("proc @heavy").unwrap(),
        );
        assert_eq!(heavy.len(), 1);
        assert_eq!(heavy[0].pid, 10);

        let all = filter_and_sort_entries(entries, &parse_trigger_query("proc @all").unwrap());
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].pid, 20);
    }

    #[test]
    fn short_project_tail_preserves_leaf_and_parent() {
        assert_eq!(
            short_project_tail("/Users/dev/very/long/path/to/projects/shengfang"),
            "…/projects/shengfang"
        );
        assert_eq!(
            short_project_tail("C:\\very\\long\\path\\to\\projects\\my-app"),
            "…\\projects\\my-app"
        );
    }

    #[test]
    fn friendly_display_name_handles_home_app_bundles_and_monorepos() {
        assert_eq!(
            friendly_display_name_with_home(
                "uuyc-mux",
                "uuyc-mux",
                Some("/Users/ervin"),
                Some("/Users/ervin")
            ),
            "uuyc-mux"
        );
        assert_eq!(
            friendly_display_name_with_home(
                "UURemoteServer",
                "",
                Some("/Applications/UURemoteServer.app/Contents/MacOS"),
                Some("/Users/ervin")
            ),
            "UURemoteServer"
        );
        assert_eq!(
            friendly_display_name_with_home(
                "node",
                "node server.js",
                Some("/Users/ervin/projects/shengfang/apps/web"),
                Some("/Users/ervin")
            ),
            "shengfang/web (node)"
        );
        assert_eq!(
            friendly_display_name_with_home(
                "node",
                "node index.js",
                Some("/Users/ervin/Library/Application Support/MySuite/Data"),
                Some("/Users/ervin")
            ),
            "MySuite (node)"
        );
        assert_eq!(format_memory_mb(1112.0), "1.1 GB");
        assert_eq!(format_memory_mb(27.0), "27 MB");
    }
}
