pub mod config_parser;
pub mod launcher;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use nookim_sdk::{
    Action, ActionOutcome, Capability, McpExposurePolicy, ModuleContext, ModuleError,
    ModuleManifest, ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal,
    SupportedOs,
};
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use pinyin::ToPinyin;

pub use crate::config_parser::{
    SshHostEntry, default_ssh_config_path, parse_ssh_config_file, parse_ssh_config_with_sources,
};
pub use crate::launcher::{
    available_terminal_options, probe_tcp, terminal_command_args, validate_ssh_alias,
    vscode_remote_args,
};

const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_QUERY_HITS: usize = 16;

struct CachedEntry {
    entry: SshHostEntry,
    note_full_pinyin: String,
    note_abbr_pinyin: String,
}

struct SshState {
    config_path: Option<PathBuf>,
    entries: Vec<CachedEntry>,
    tracked_mtimes: Vec<(PathBuf, Option<SystemTime>)>,
    preferred_terminal: Option<String>,
    loaded: bool,
    parse_count: usize,
}

impl SshState {
    fn new(config_path: Option<PathBuf>) -> Self {
        Self {
            config_path,
            entries: Vec::new(),
            tracked_mtimes: Vec::new(),
            preferred_terminal: None,
            loaded: false,
            parse_count: 0,
        }
    }

    fn refresh_if_needed(&mut self) {
        if self.loaded && self.mtimes_unchanged() {
            return;
        }
        let Some(path) = self.config_path.clone() else {
            self.entries.clear();
            self.tracked_mtimes.clear();
            self.loaded = true;
            return;
        };
        let (parsed, tracked_mtimes) = parse_ssh_config_with_sources(&path);
        self.entries = parsed
            .into_iter()
            .map(|entry| {
                let (note_full_pinyin, note_abbr_pinyin) = entry
                    .note
                    .as_deref()
                    .map(build_pinyin_keys)
                    .unwrap_or_default();
                CachedEntry {
                    entry,
                    note_full_pinyin,
                    note_abbr_pinyin,
                }
            })
            .collect();
        self.tracked_mtimes = tracked_mtimes;
        self.loaded = true;
        self.parse_count += 1;
    }

    fn mtimes_unchanged(&self) -> bool {
        self.tracked_mtimes
            .iter()
            .all(|(path, cached)| config_parser::file_mtime(path) == *cached)
    }

    fn search_scored(&mut self, query: &str) -> Vec<(SshHostEntry, u32)> {
        self.refresh_if_needed();
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return self
                .entries
                .iter()
                .enumerate()
                .map(|(idx, item)| {
                    let score = 500u32.saturating_sub((idx as u32).min(400));
                    (item.entry.clone(), score)
                })
                .collect();
        }

        let mut matcher = Matcher::new(Config::DEFAULT);
        let pattern = Pattern::parse(trimmed, CaseMatching::Ignore, Normalization::Smart);
        let mut buf = Vec::new();
        let q_lower = trimmed.to_ascii_lowercase();
        let mut scored = Vec::new();

        for item in &self.entries {
            let entry = &item.entry;
            let mut best: Option<u32> = None;

            if entry.alias.eq_ignore_ascii_case(trimmed) {
                best = Some(1000);
            } else if entry.alias.to_ascii_lowercase().starts_with(&q_lower) {
                best = Some(860);
            }

            if let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, &entry.alias) {
                let boost = if entry.alias.to_ascii_lowercase().starts_with(&q_lower) {
                    120
                } else {
                    80
                };
                best = Some(best.map_or(s + boost, |cur| cur.max(s + boost)));
            }

            if let Some(host_name) = entry.host_name.as_deref()
                && let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, host_name)
            {
                best = Some(best.map_or(s + 30, |cur| cur.max(s + 30)));
            }

            if let Some(user) = entry.user.as_deref()
                && let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, user)
            {
                best = Some(best.map_or(s + 10, |cur| cur.max(s + 10)));
            }

            if let Some(note) = entry.note.as_deref()
                && let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, note)
            {
                best = Some(best.map_or(s + 50, |cur| cur.max(s + 50)));
            }

            if !item.note_full_pinyin.is_empty()
                && let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, &item.note_full_pinyin)
            {
                best = Some(best.map_or(s + 35, |cur| cur.max(s + 35)));
            }

            if !item.note_abbr_pinyin.is_empty()
                && let Some(s) = fuzzy_score(&pattern, &mut matcher, &mut buf, &item.note_abbr_pinyin)
            {
                let bonus = if item.note_abbr_pinyin.starts_with(&q_lower) {
                    65
                } else {
                    25
                };
                best = Some(best.map_or(s + bonus, |cur| cur.max(s + bonus)));
            }

            if let Some(score) = best {
                scored.push((entry.clone(), score));
            }
        }

        scored.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.alias.cmp(&b.0.alias)));
        scored
    }

    fn find_host(&mut self, alias: &str) -> Option<SshHostEntry> {
        self.refresh_if_needed();
        self.entries
            .iter()
            .find(|item| item.entry.alias == alias)
            .or_else(|| {
                self.entries
                    .iter()
                    .find(|item| item.entry.alias.eq_ignore_ascii_case(alias))
            })
            .map(|item| item.entry.clone())
    }
}

#[derive(Clone)]
pub struct SshHandle {
    state: Arc<Mutex<SshState>>,
}

impl Default for SshHandle {
    fn default() -> Self {
        Self::new()
    }
}

impl SshHandle {
    pub fn new() -> Self {
        Self {
            state: Arc::new(Mutex::new(SshState::new(default_ssh_config_path()))),
        }
    }

    pub fn with_config_path(path: PathBuf) -> Self {
        Self {
            state: Arc::new(Mutex::new(SshState::new(Some(path)))),
        }
    }

    pub fn list_hosts(&self) -> Vec<SshHostEntry> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        state.refresh_if_needed();
        state.entries.iter().map(|item| item.entry.clone()).collect()
    }

    pub fn search_hosts(&self, query: &str) -> Vec<SshHostEntry> {
        let Ok(mut state) = self.state.lock() else {
            return Vec::new();
        };
        state
            .search_scored(query)
            .into_iter()
            .map(|(entry, _)| entry)
            .collect()
    }

    pub fn set_preferred_terminal(&self, app: Option<String>) {
        if let Ok(mut state) = self.state.lock() {
            state.preferred_terminal = app.and_then(|s| {
                let trimmed = s.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_string())
            });
        }
    }

    pub fn preferred_terminal(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|state| state.preferred_terminal.clone())
    }

    pub fn connect_terminal(&self, alias: &str) -> Result<String, String> {
        validate_ssh_alias(alias)?;
        let preferred = self.preferred_terminal();
        let (program, args) =
            terminal_command_args(preferred.as_deref(), alias, cfg!(target_os = "macos"));
        let hal = nookim_platform::create_platform_hal();
        hal.spawn_detached(&program, &args)
            .map_err(|e| format!("启动终端连接 {alias} 失败: {e}"))?;
        Ok(format!("已在终端连接 {alias}"))
    }

    pub fn open_vscode_remote(&self, alias: &str) -> Result<String, String> {
        validate_ssh_alias(alias)?;
        let (program, args) = vscode_remote_args(alias);
        let hal = nookim_platform::create_platform_hal();
        hal.spawn_detached(&program, &args)
            .map_err(|e| format!("启动 VS Code Remote 连接 {alias} 失败: {e}"))?;
        Ok(format!("正在用 VS Code 连接 {alias}"))
    }

    pub fn probe_host(&self, alias: &str) -> Result<String, String> {
        validate_ssh_alias(alias)?;
        let entry = self
            .state
            .lock()
            .map_err(|_| "SSH 状态锁异常".to_string())?
            .find_host(alias)
            .ok_or_else(|| format!("未找到 SSH 主机: {alias}"))?;
        let host = entry.host_name.as_deref().unwrap_or(&entry.alias);
        let port = entry.port;
        let elapsed = probe_tcp(host, port, DEFAULT_PROBE_TIMEOUT)?;
        Ok(format!(
            "{alias} ({host}:{port}) 可达 · {}ms",
            elapsed.as_millis()
        ))
    }

    pub fn copy_ssh_command(&self, alias: &str) -> String {
        format!("ssh {alias}")
    }

    #[cfg(test)]
    fn parse_count(&self) -> usize {
        self.state.lock().map(|s| s.parse_count).unwrap_or(0)
    }
}

pub struct SshModule {
    manifest: ModuleManifest,
    handle: SshHandle,
}

impl Default for SshModule {
    fn default() -> Self {
        Self::new().0
    }
}

impl SshModule {
    pub fn new() -> (Self, SshHandle) {
        Self::from_handle(SshHandle::new())
    }

    pub fn with_config_path(path: PathBuf) -> (Self, SshHandle) {
        Self::from_handle(SshHandle::with_config_path(path))
    }

    pub fn from_handle(handle: SshHandle) -> (Self, SshHandle) {
        let module = Self {
            manifest: ModuleManifest {
                id: "builtin.ssh",
                name: "SSH 主机",
                icon: "terminal",
                triggers: &["ssh"],
                capabilities: &[Capability::RunCommand],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle: handle.clone(),
        };
        (module, handle)
    }

    pub fn handle(&self) -> SshHandle {
        self.handle.clone()
    }
}

impl NookimModule for SshModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let raw = input.raw_input.trim();
        let Some(filter) = parse_ssh_prefix(raw) else {
            return Vec::new();
        };

        let Ok(mut state) = self.handle.state.lock() else {
            return Vec::new();
        };

        let mut results = state.search_scored(filter);
        results.truncate(MAX_QUERY_HITS);
        results
            .into_iter()
            .map(|(entry, score)| {
                build_host_hit(self.manifest.id, &entry, score.saturating_add(300))
            })
            .collect()
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        let alias = extract_alias(&payload)?;
        validate_ssh_alias(&alias).map_err(ModuleError::InvalidPayload)?;

        match action_id {
            "ssh.connect" => {
                let preferred = self.handle.preferred_terminal();
                let (program, args) =
                    terminal_command_args(preferred.as_deref(), &alias, cfg!(target_os = "macos"));
                Ok(ActionOutcome::SpawnDetached { program, args })
            }
            "ssh.vscode" => {
                let (program, args) = vscode_remote_args(&alias);
                Ok(ActionOutcome::SpawnDetached { program, args })
            }
            "ssh.copy" => Ok(ActionOutcome::CopyToClipboard(
                self.handle.copy_ssh_command(&alias),
            )),
            "ssh.probe" => self
                .handle
                .probe_host(&alias)
                .map(ActionOutcome::StatusHint)
                .map_err(ModuleError::Execution),
            _ => Err(ModuleError::InvalidPayload(format!(
                "未知 SSH 动作: {action_id}"
            ))),
        }
    }
}

fn parse_ssh_prefix(raw: &str) -> Option<&str> {
    if raw.eq_ignore_ascii_case("ssh") {
        return Some("");
    }
    if raw.len() > 3 && raw.is_char_boundary(3) && raw[..3].eq_ignore_ascii_case("ssh") {
        let rest = &raw[3..];
        if rest.starts_with(char::is_whitespace) {
            return Some(rest.trim());
        }
    }
    None
}

fn extract_alias(payload: &Payload) -> ModuleResult<String> {
    match payload {
        Payload::Text(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() {
                Err(ModuleError::InvalidPayload("缺少 SSH 主机别名".into()))
            } else {
                Ok(trimmed.to_string())
            }
        }
        Payload::Json(val) => val
            .get("alias")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .ok_or_else(|| ModuleError::InvalidPayload("JSON 载荷缺少 alias 字段".into())),
        _ => Err(ModuleError::InvalidPayload("无效的 SSH 动作载荷".into())),
    }
}

fn build_host_hit(module_id: &str, entry: &SshHostEntry, score: u32) -> QueryHit {
    let meta = format_host_meta(entry);
    QueryHit {
        module_id: module_id.into(),
        id: format!("ssh:{}", entry.alias),
        icon: "terminal".into(),
        icon_image: None,
        title: entry.alias.clone(),
        meta: Some(meta),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: "ssh.connect".into(),
            label: "在终端连接".into(),
            icon: "terminal".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![
            Action {
                id: "ssh.vscode".into(),
                label: "用 VS Code Remote 打开".into(),
                icon: "open".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: "ssh.copy".into(),
                label: "复制 ssh 命令".into(),
                icon: "copy".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: "ssh.probe".into(),
                label: "探测端口连通性".into(),
                icon: "search".into(),
                shortcut: None,
                requires_confirmation: false,
            },
        ],
    }
}

fn format_host_meta(entry: &SshHostEntry) -> String {
    let mut parts = Vec::new();
    let host = entry.host_name.as_deref().unwrap_or(&entry.alias);
    let endpoint = match (entry.user.as_deref(), entry.port) {
        (Some(user), 22) => format!("{user}@{host}"),
        (Some(user), port) => format!("{user}@{host}:{port}"),
        (None, 22) => host.to_string(),
        (None, port) => format!("{host}:{port}"),
    };
    parts.push(endpoint);

    if let Some(jump) = entry.proxy_jump.as_deref() {
        parts.push(format!("跳板 {jump}"));
    }
    if let Some(note) = entry.note.as_deref() {
        parts.push(note.to_string());
    }
    parts.join(" · ")
}

fn fuzzy_score(
    pattern: &Pattern,
    matcher: &mut Matcher,
    buf: &mut Vec<char>,
    haystack: &str,
) -> Option<u32> {
    if haystack.is_empty() {
        return None;
    }
    let score = pattern.score(Utf32Str::new(haystack, buf), matcher)?;
    Some(score)
}

fn build_pinyin_keys(text: &str) -> (String, String) {
    let mut full = String::new();
    let mut abbr = String::new();
    for ch in text.chars() {
        if let Some(py) = ch.to_pinyin() {
            let plain = py.plain();
            full.push_str(plain);
            if let Some(first) = plain.chars().next() {
                abbr.push(first);
            }
        } else if ch.is_ascii_alphanumeric() {
            let lower = ch.to_ascii_lowercase();
            full.push(lower);
            abbr.push(lower);
        }
    }
    (full, abbr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::thread;

    use nookim_sdk::{PermissionReport, TargetPrivilege};

    static TEST_COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "nookim-mod-ssh-test-{prefix}-{}-{id}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn write(&self, rel: &str, content: &str) -> PathBuf {
            let full = self.path.join(rel);
            if let Some(parent) = full.parent() {
                fs::create_dir_all(parent).expect("create parent dir");
            }
            fs::write(&full, content).expect("write test file");
            full
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: "builtin.ssh".into(),
            data_dir: std::env::temp_dir(),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Unknown,
            },
        }
    }

    #[test]
    fn parses_basic_hosts_and_options() {
        let dir = TempDir::new("basic");
        let cfg = dir.write(
            "config",
            r#"
Host prod-web prod-api
    HostName 10.0.1.10
    User deploy
    Port 2222
    ProxyJump bastion

Host dev
    HostName=127.0.0.1

Match host exec "test -f /tmp/x"
    User matchuser

Host staging
    HostName 10.0.2.5
    ProxyCommand "ssh -W %h:%p jump"
"#,
        );

        let hosts = parse_ssh_config_file(&cfg);
        assert_eq!(hosts.len(), 4);

        assert_eq!(hosts[0].alias, "prod-web");
        assert_eq!(hosts[0].host_name.as_deref(), Some("10.0.1.10"));
        assert_eq!(hosts[0].user.as_deref(), Some("deploy"));
        assert_eq!(hosts[0].port, 2222);
        assert_eq!(hosts[0].proxy_jump.as_deref(), Some("bastion"));
        assert_eq!(hosts[0].source_file, cfg);

        assert_eq!(hosts[1].alias, "prod-api");
        assert_eq!(hosts[1].host_name.as_deref(), Some("10.0.1.10"));
        assert_eq!(hosts[1].port, 2222);

        assert_eq!(hosts[2].alias, "dev");
        assert_eq!(hosts[2].host_name.as_deref(), Some("127.0.0.1"));
        assert_eq!(hosts[2].user, None);
        assert_eq!(hosts[2].port, 22);

        assert_eq!(hosts[3].alias, "staging");
        assert_eq!(hosts[3].host_name.as_deref(), Some("10.0.2.5"));
        assert_eq!(hosts[3].port, 22);
        assert_eq!(hosts[3].proxy_command.as_deref(), Some("ssh -W %h:%p jump"));
    }

    #[test]
    fn filters_wildcard_and_negated_hosts() {
        let dir = TempDir::new("wildcard");
        let cfg = dir.write(
            "config",
            r#"
Host *
    ServerAliveInterval 60

Host *.internal
    User ops

Host web?
    Port 2022

Host !bastion good-host *.tmp !ignored
    HostName 192.168.1.20
"#,
        );

        let hosts = parse_ssh_config_file(&cfg);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].alias, "good-host");
        assert_eq!(hosts[0].host_name.as_deref(), Some("192.168.1.20"));
    }

    #[test]
    fn extracts_adjacent_comment_notes_only() {
        let dir = TempDir::new("notes");
        let cfg = dir.write(
            "config",
            r#"
# 文件顶部说明不应绑定

# --------
# 生产数据库
# 主库节点
Host prod-db
    HostName 10.1.0.1
    # 这是内部字段注释
    Port 2200

Host plain
    HostName 10.1.0.2
"#,
        );

        let hosts = parse_ssh_config_file(&cfg);
        assert_eq!(hosts.len(), 2);
        assert_eq!(hosts[0].note.as_deref(), Some("生产数据库 · 主库节点"));
        assert_eq!(hosts[1].note, None);
    }

    #[test]
    fn supports_recursive_include_and_globs() {
        let dir = TempDir::new("include");
        let abs_extra = dir.write(
            "extra/abs.conf",
            "Host abs-box\n    HostName 10.9.9.9\n",
        );
        dir.write(
            "conf.d/a.conf",
            "Host alpha\n    HostName 10.0.0.1\n",
        );
        dir.write(
            "conf.d/b.conf",
            "Include conf.d/sub/deep.conf\nHost beta\n    HostName 10.0.0.2\n",
        );
        dir.write(
            "conf.d/sub/deep.conf",
            "Host gamma\n    HostName 10.0.0.3\n",
        );
        dir.write("conf.d/ignore.txt", "Host nope\n");
        let cfg = dir.write(
            "config",
            &format!(
                "Include conf.d/*.conf\nInclude {}\nHost root\n    HostName 10.0.0.9\n",
                abs_extra.display()
            ),
        );

        let aliases: Vec<String> = parse_ssh_config_file(&cfg)
            .into_iter()
            .map(|h| h.alias)
            .collect();
        assert_eq!(aliases, vec!["alpha", "gamma", "beta", "abs-box", "root"]);
    }

    #[test]
    fn prevents_circular_includes_and_enforces_max_depth() {
        let dir = TempDir::new("cycle");
        let cfg = dir.write(
            "config",
            "Include b.conf\nHost a-host\n    HostName 1.1.1.1\n",
        );
        dir.write(
            "b.conf",
            "Include config\nHost b-host\n    HostName 2.2.2.2\n",
        );

        let aliases: Vec<String> = parse_ssh_config_file(&cfg)
            .into_iter()
            .map(|h| h.alias)
            .collect();
        assert_eq!(aliases, vec!["b-host", "a-host"]);

        let deep_dir = TempDir::new("depth");
        for i in 0..=10 {
            let next = if i < 10 {
                format!("Include d{}.conf\n", i + 1)
            } else {
                String::new()
            };
            deep_dir.write(
                &format!("d{i}.conf"),
                &format!("{next}Host h{i}\n    HostName 10.0.0.{i}\n"),
            );
        }
        let deep_aliases: Vec<String> = parse_ssh_config_file(&deep_dir.path().join("d0.conf"))
            .into_iter()
            .map(|h| h.alias)
            .collect();
        assert!(deep_aliases.contains(&"h8".to_string()));
        assert!(!deep_aliases.contains(&"h9".to_string()));
        assert!(!deep_aliases.contains(&"h10".to_string()));
    }

    #[cfg(unix)]
    #[test]
    fn never_reads_identity_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new("identity");
        let key_path = dir.write("id_ed25519", "Host fake-from-private-key\n");
        let mut perms = fs::metadata(&key_path).expect("meta").permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&key_path, perms).expect("chmod 000");

        let cfg = dir.write(
            "config",
            &format!(
                "Host secure-box\n    HostName 10.0.0.8\n    IdentityFile {}\n    IdentityFile ~/.ssh/id_rsa\n",
                key_path.display()
            ),
        );

        let hosts = parse_ssh_config_file(&cfg);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].alias, "secure-box");

        let mut restore = fs::metadata(&key_path).expect("meta").permissions();
        restore.set_mode(0o600);
        let _ = fs::set_permissions(&key_path, restore);
    }

    #[test]
    fn mtime_cache_skips_reparse_until_modified() {
        let dir = TempDir::new("cache");
        let cfg = dir.write("config", "Host one\n    HostName 1.1.1.1\n");
        let handle = SshHandle::with_config_path(cfg.clone());

        assert_eq!(handle.list_hosts().len(), 1);
        assert_eq!(handle.parse_count(), 1);
        assert_eq!(handle.list_hosts().len(), 1);
        assert_eq!(handle.parse_count(), 1);

        thread::sleep(Duration::from_millis(20));
        let updated = "Host one\n    HostName 1.1.1.1\nHost two\n    HostName 2.2.2.2\n";
        let mut retries = 0;
        let initial_mtime = config_parser::file_mtime(&cfg);
        loop {
            fs::write(&cfg, updated).expect("update config");
            if config_parser::file_mtime(&cfg) != initial_mtime || retries >= 20 {
                break;
            }
            retries += 1;
            thread::sleep(Duration::from_millis(100));
        }

        if config_parser::file_mtime(&cfg) != initial_mtime {
            assert_eq!(handle.list_hosts().len(), 2);
            assert_eq!(handle.parse_count(), 2);
        }
    }

    #[test]
    fn validates_ssh_aliases_against_injection() {
        for ok in ["prod", "prod-web.01", "user@host:22", "db_master"] {
            assert!(validate_ssh_alias(ok).is_ok(), "expected ok for {ok}");
        }

        for bad in [
            "",
            " ",
            "-oProxyCommand=id",
            "host;rm -rf /",
            "host|cat /etc/passwd",
            "host&&id",
            "host`id`",
            "$(id)",
            "host\nid",
            "host\rid",
            "host'name",
            "host\"name",
            "host name",
            "host\\name",
        ] {
            assert!(validate_ssh_alias(bad).is_err(), "expected err for {bad:?}");
        }
    }

    #[test]
    fn builds_safe_arg_arrays_for_macos_and_windows() {
        let (prog, args) = terminal_command_args(None, "prod", true);
        assert_eq!(prog, "osascript");
        assert!(args.iter().any(|a| a.contains("quoted form of item 1 of argv")));
        assert_eq!(args.last().map(String::as_str), Some("prod"));
        assert!(!args.iter().any(|a| a.contains("ssh prod")));

        let (prog, args) = terminal_command_args(Some("iTerm2"), "prod", true);
        assert_eq!(prog, "osascript");
        assert_eq!(args.last().map(String::as_str), Some("prod"));

        let (prog, args) = terminal_command_args(Some("ghostty"), "prod", true);
        assert_eq!(prog, "open");
        assert_eq!(args, vec!["-na", "Ghostty", "--args", "-e", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(Some("wezterm"), "prod", true);
        assert_eq!(prog, "wezterm");
        assert_eq!(args, vec!["start", "--", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(Some("warp"), "prod", true);
        assert_eq!(prog, "open");
        assert_eq!(args, vec!["-na", "Warp", "--args", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(Some("kitty"), "prod", true);
        assert_eq!(prog, "kitty");
        assert_eq!(args, vec!["--", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(Some("alacritty"), "prod", true);
        assert_eq!(prog, "alacritty");
        assert_eq!(args, vec!["-e", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(None, "prod", false);
        assert_eq!(prog, "wt.exe");
        assert_eq!(args, vec!["new-tab", "--", "ssh", "prod"]);

        let (prog, args) = terminal_command_args(Some("powershell"), "prod", false);
        assert_eq!(prog, "powershell.exe");
        assert_eq!(args, vec!["-NoExit", "-Command", "ssh 'prod'"]);

        let (prog, args) = terminal_command_args(Some("cmd"), "prod", false);
        assert_eq!(prog, "cmd.exe");
        assert_eq!(args, vec!["/k", "ssh", "prod"]);

        let (prog, args) = vscode_remote_args("prod");
        assert_eq!(prog, "code");
        assert_eq!(args, vec!["--remote", "ssh-remote+prod"]);

        assert!(!available_terminal_options(true).is_empty());
        assert!(!available_terminal_options(false).is_empty());
    }

    #[test]
    fn searches_hosts_by_alias_host_user_and_pinyin_note() {
        let dir = TempDir::new("search");
        let cfg = dir.write(
            "config",
            r#"
# 生产网关
Host prod-gw
    HostName 10.10.0.1
    User admin

# 开发容器
Host dev-box
    HostName 192.168.50.10
    User coder
"#,
        );
        let handle = SshHandle::with_config_path(cfg);

        assert_eq!(handle.search_hosts("prod-gw")[0].alias, "prod-gw");
        assert_eq!(handle.search_hosts("192.168.50")[0].alias, "dev-box");
        assert_eq!(handle.search_hosts("admin")[0].alias, "prod-gw");
        assert_eq!(handle.search_hosts("生产")[0].alias, "prod-gw");
        assert_eq!(handle.search_hosts("scwg")[0].alias, "prod-gw");
        assert_eq!(handle.copy_ssh_command("prod-gw"), "ssh prod-gw");
    }

    #[test]
    fn probe_tcp_detects_open_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();

        let dir = TempDir::new("probe");
        let cfg = dir.write(
            "config",
            &format!("Host local-test\n    HostName 127.0.0.1\n    Port {port}\n"),
        );
        let handle = SshHandle::with_config_path(cfg);
        let ok = handle.probe_host("local-test").expect("probe succeeds");
        assert!(ok.contains("可达"));
        assert!(ok.contains(&port.to_string()));
        drop(listener);
    }

    #[test]
    fn module_manifest_query_and_execute_work() {
        let dir = TempDir::new("module");
        let cfg = dir.write(
            "config",
            "# 主集群\nHost alpha\n    HostName 10.0.0.1\n    User ops\n",
        );
        let (module, _handle) = SshModule::with_config_path(cfg);
        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.ssh");
        assert_eq!(manifest.name, "SSH 主机");
        assert_eq!(manifest.triggers, &["ssh"]);
        assert!(manifest.default_enabled);
        assert!(!manifest.core_locked);
        assert_eq!(manifest.supported_os, SupportedOs::All);

        assert!(
            module
                .query(&QueryContext {
                    raw_input: "".into(),
                    clipboard: None,
                })
                .is_empty()
        );
        assert!(
            module
                .query(&QueryContext {
                    raw_input: ">ls".into(),
                    clipboard: None,
                })
                .is_empty()
        );

        let prefix_hits = module.query(&QueryContext {
            raw_input: "ssh alpha".into(),
            clipboard: None,
        });
        assert_eq!(prefix_hits.len(), 1);
        assert_eq!(prefix_hits[0].primary_action.id, "ssh.connect");
        let secondary_ids: Vec<&str> = prefix_hits[0]
            .secondary_actions
            .iter()
            .map(|a| a.id.as_str())
            .collect();
        assert_eq!(secondary_ids, vec!["ssh.vscode", "ssh.copy", "ssh.probe"]);

        assert!(
            module
                .query(&QueryContext {
                    raw_input: "alpha".into(),
                    clipboard: None,
                })
                .is_empty()
        );

        let ctx = test_ctx();
        match module
            .execute("ssh.connect", Payload::Text("alpha".into()), &ctx)
            .expect("connect")
        {
            ActionOutcome::SpawnDetached { program, args } => {
                assert!(!program.is_empty());
                assert!(args.iter().any(|a| a == "alpha"));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        match module
            .execute("ssh.vscode", Payload::Text("alpha".into()), &ctx)
            .expect("vscode")
        {
            ActionOutcome::SpawnDetached { program, args } => {
                assert_eq!(program, "code");
                assert_eq!(args, vec!["--remote", "ssh-remote+alpha"]);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }

        match module
            .execute("ssh.copy", Payload::Text("alpha".into()), &ctx)
            .expect("copy")
        {
            ActionOutcome::CopyToClipboard(cmd) => assert_eq!(cmd, "ssh alpha"),
            other => panic!("unexpected outcome: {other:?}"),
        }

        assert!(
            module
                .execute("ssh.connect", Payload::Text("alpha;id".into()), &ctx)
                .is_err()
        );
    }

    #[test]
    fn query_requires_ssh_trigger_prefix() {
        let dir = TempDir::new("trigger-prefix");
        let cfg = dir.write(
            "config",
            r#"
Host alpha
    HostName 10.0.1.105
    User ops

Host node-105
    HostName 192.168.10.5
"#,
        );
        let (module, _handle) = SshModule::with_config_path(cfg);

        for bare in ["", "   ", ">ssh", "10", "105", "alpha", "node-105", "sshalpha", "SSHnode-105"] {
            assert!(
                module
                    .query(&QueryContext {
                        raw_input: bare.into(),
                        clipboard: None,
                    })
                    .is_empty(),
                "expected empty hits for bare query {bare:?}"
            );
        }

        for list_all in ["ssh", "SSH", "  ssh  ", "  SSH   "] {
            let hits = module.query(&QueryContext {
                raw_input: list_all.into(),
                clipboard: None,
            });
            assert_eq!(hits.len(), 2, "expected all hosts for {list_all:?}");
        }

        for filtered in ["ssh 105", "SSH  105", "ssh\t105"] {
            let hits = module.query(&QueryContext {
                raw_input: filtered.into(),
                clipboard: None,
            });
            assert!(!hits.is_empty(), "expected hits for {filtered:?}");
            assert!(hits.iter().any(|h| h.title == "node-105"));
            assert!(hits.iter().any(|h| h.title == "alpha"));
        }

        let alpha_hits = module.query(&QueryContext {
            raw_input: "  SsH alpha  ".into(),
            clipboard: None,
        });
        assert_eq!(alpha_hits.len(), 1);
        assert_eq!(alpha_hits[0].title, "alpha");
    }
}
