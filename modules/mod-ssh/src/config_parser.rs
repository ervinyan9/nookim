use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const DEFAULT_SSH_PORT: u16 = 22;
const MAX_INCLUDE_DEPTH: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshHostEntry {
    pub alias: String,
    pub host_name: Option<String>,
    pub user: Option<String>,
    pub port: u16,
    pub proxy_jump: Option<String>,
    pub proxy_command: Option<String>,
    pub note: Option<String>,
    pub source_file: PathBuf,
}

#[derive(Default)]
struct PendingHostBlock {
    aliases: Vec<String>,
    host_name: Option<String>,
    user: Option<String>,
    port: Option<u16>,
    proxy_jump: Option<String>,
    proxy_command: Option<String>,
    note: Option<String>,
    source_file: PathBuf,
}

impl PendingHostBlock {
    fn flush_into(self, out: &mut Vec<SshHostEntry>) {
        for alias in self.aliases {
            out.push(SshHostEntry {
                alias,
                host_name: self.host_name.clone(),
                user: self.user.clone(),
                port: self.port.unwrap_or(DEFAULT_SSH_PORT),
                proxy_jump: self.proxy_jump.clone(),
                proxy_command: self.proxy_command.clone(),
                note: self.note.clone(),
                source_file: self.source_file.clone(),
            });
        }
    }
}

pub fn default_ssh_config_path() -> Option<PathBuf> {
    user_home_dir().map(|home| home.join(".ssh").join("config"))
}

pub fn parse_ssh_config_file(path: &Path) -> Vec<SshHostEntry> {
    parse_ssh_config_with_sources(path).0
}

pub fn parse_ssh_config_with_sources(
    path: &Path,
) -> (Vec<SshHostEntry>, Vec<(PathBuf, Option<SystemTime>)>) {
    let base_dir = path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    let mut entries = Vec::new();
    let mut visited = HashSet::new();
    let mut tracked_mtimes = Vec::new();
    let mut tracked_paths = HashSet::new();

    parse_recursive(
        path,
        &base_dir,
        0,
        &mut visited,
        &mut tracked_paths,
        &mut tracked_mtimes,
        &mut entries,
    );

    (entries, tracked_mtimes)
}

fn record_mtime(
    path: &Path,
    tracked_paths: &mut HashSet<PathBuf>,
    tracked_mtimes: &mut Vec<(PathBuf, Option<SystemTime>)>,
) {
    let buf = path.to_path_buf();
    if tracked_paths.insert(buf.clone()) {
        let mtime = file_mtime(path);
        tracked_mtimes.push((buf, mtime));
    }
}

pub(crate) fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok().and_then(|meta| meta.modified().ok())
}

fn parse_recursive(
    path: &Path,
    base_dir: &Path,
    depth: usize,
    visited: &mut HashSet<PathBuf>,
    tracked_paths: &mut HashSet<PathBuf>,
    tracked_mtimes: &mut Vec<(PathBuf, Option<SystemTime>)>,
    entries: &mut Vec<SshHostEntry>,
) {
    if depth > MAX_INCLUDE_DEPTH {
        return;
    }

    record_mtime(path, tracked_paths, tracked_mtimes);

    let canonical = match fs::canonicalize(path) {
        Ok(p) => p,
        Err(_) => return,
    };
    if !visited.insert(canonical.clone()) {
        return;
    }

    let Ok(content) = fs::read_to_string(&canonical) else {
        return;
    };

    let mut current: Option<PendingHostBlock> = None;
    let mut pending_comments: Vec<String> = Vec::new();

    for raw_line in content.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            pending_comments.clear();
            continue;
        }

        if let Some(comment) = trimmed.strip_prefix('#') {
            if let Some(cleaned) = clean_comment_line(comment) {
                pending_comments.push(cleaned);
            }
            continue;
        }

        let Some((key, value)) = split_directive(trimmed) else {
            pending_comments.clear();
            continue;
        };

        let key_lower = key.to_ascii_lowercase();
        match key_lower.as_str() {
            "host" => {
                if let Some(block) = current.take() {
                    block.flush_into(entries);
                }
                let note = join_comments(&mut pending_comments);
                let aliases: Vec<String> = split_tokens(value)
                    .into_iter()
                    .filter(|token| is_concrete_alias(token))
                    .collect();
                if !aliases.is_empty() {
                    current = Some(PendingHostBlock {
                        aliases,
                        note,
                        source_file: path.to_path_buf(),
                        ..PendingHostBlock::default()
                    });
                }
            }
            "match" => {
                pending_comments.clear();
                if let Some(block) = current.take() {
                    block.flush_into(entries);
                }
            }
            "include" => {
                pending_comments.clear();
                if let Some(block) = current.take() {
                    block.flush_into(entries);
                }
                for pattern in split_tokens(value) {
                    let expanded = expand_include_pattern(&pattern, base_dir, tracked_paths, tracked_mtimes);
                    for included in expanded {
                        parse_recursive(
                            &included,
                            base_dir,
                            depth + 1,
                            visited,
                            tracked_paths,
                            tracked_mtimes,
                            entries,
                        );
                    }
                }
            }
            "identityfile" => {
                pending_comments.clear();
            }
            "hostname" => {
                pending_comments.clear();
                if let Some(block) = current.as_mut() {
                    let val = strip_quotes(value.trim());
                    if !val.is_empty() {
                        block.host_name = Some(val.to_string());
                    }
                }
            }
            "user" => {
                pending_comments.clear();
                if let Some(block) = current.as_mut() {
                    let val = strip_quotes(value.trim());
                    if !val.is_empty() {
                        block.user = Some(val.to_string());
                    }
                }
            }
            "port" => {
                pending_comments.clear();
                if let Some(block) = current.as_mut()
                    && let Ok(port) = strip_quotes(value.trim()).parse::<u16>()
                    && port > 0
                {
                    block.port = Some(port);
                }
            }
            "proxyjump" => {
                pending_comments.clear();
                if let Some(block) = current.as_mut() {
                    let val = strip_quotes(value.trim());
                    if !val.is_empty() && !val.eq_ignore_ascii_case("none") {
                        block.proxy_jump = Some(val.to_string());
                    }
                }
            }
            "proxycommand" => {
                pending_comments.clear();
                if let Some(block) = current.as_mut() {
                    let val = strip_quotes(value.trim());
                    if !val.is_empty() && !val.eq_ignore_ascii_case("none") {
                        block.proxy_command = Some(val.to_string());
                    }
                }
            }
            _ => {
                pending_comments.clear();
            }
        }
    }

    if let Some(block) = current.take() {
        block.flush_into(entries);
    }
}

fn split_directive(line: &str) -> Option<(&str, &str)> {
    let split_idx = line
        .char_indices()
        .find(|(_, ch)| ch.is_whitespace() || *ch == '=')
        .map(|(idx, _)| idx)?;
    let key = line[..split_idx].trim();
    if key.is_empty() {
        return None;
    }
    let rest = line[split_idx..].trim_start();
    let value = rest.strip_prefix('=').unwrap_or(rest).trim();
    Some((key, value))
}

fn split_tokens(input: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;

    for ch in input.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => {
                current.push(ch);
            }
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !current.is_empty() {
                    tokens.push(std::mem::take(&mut current));
                }
            }
            None => {
                current.push(ch);
            }
        }
    }

    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

fn strip_quotes(s: &str) -> &str {
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"')) || (s.starts_with('\'') && s.ends_with('\'')))
    {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn is_concrete_alias(token: &str) -> bool {
    !token.is_empty()
        && !token.starts_with('!')
        && !token.contains('*')
        && !token.contains('?')
}

fn clean_comment_line(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_start_matches('#').trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .all(|ch| matches!(ch, '-' | '=' | '_' | '*' | '#' | '~' | ' '))
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn join_comments(comments: &mut Vec<String>) -> Option<String> {
    if comments.is_empty() {
        return None;
    }
    let joined = comments.join(" · ");
    comments.clear();
    Some(joined)
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn expand_tilde(pattern: &str) -> PathBuf {
    if pattern == "~" {
        return user_home_dir().unwrap_or_else(|| PathBuf::from(pattern));
    }
    if let Some(rest) = pattern.strip_prefix("~/").or_else(|| pattern.strip_prefix("~\\"))
        && let Some(home) = user_home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(pattern)
}

fn expand_include_pattern(
    pattern: &str,
    base_dir: &Path,
    tracked_paths: &mut HashSet<PathBuf>,
    tracked_mtimes: &mut Vec<(PathBuf, Option<SystemTime>)>,
) -> Vec<PathBuf> {
    let expanded = expand_tilde(pattern);
    let resolved = if expanded.is_absolute() {
        expanded
    } else {
        base_dir.join(expanded)
    };

    let resolved_str = resolved.to_string_lossy();
    if !resolved_str.contains('*') && !resolved_str.contains('?') {
        return vec![resolved];
    }

    let Some(file_pat) = resolved.file_name().and_then(|n| n.to_str()) else {
        return Vec::new();
    };
    let Some(parent) = resolved.parent() else {
        return Vec::new();
    };

    if parent.to_string_lossy().contains('*') || parent.to_string_lossy().contains('?') {
        return Vec::new();
    }

    record_mtime(parent, tracked_paths, tracked_mtimes);

    let Ok(read_dir) = fs::read_dir(parent) else {
        return Vec::new();
    };

    let mut matched = Vec::new();
    for entry in read_dir.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if wildcard_match(file_pat, name) {
            matched.push(path);
        }
    }
    matched.sort();
    matched
}

fn wildcard_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(si) = star_idx {
            pi = si + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }

    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }

    pi == p.len()
}
