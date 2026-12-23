use pinyin::ToPinyin;
use serde::{Deserialize, Serialize};

use crate::{ArchivedTerm, LexiconThread, LexiconTurnResult};

pub const REF_ROW_HEIGHT: f32 = 32.0;
pub const REF_LIST_MAX_HEIGHT: f32 = 128.0;
pub const REF_SCROLLBAR_HIT_WIDTH: f32 = 16.0;
pub const REF_SCROLLBAR_IDLE_WIDTH: f32 = 4.0;
pub const REF_SCROLLBAR_ACTIVE_WIDTH: f32 = 10.0;
pub const REF_SCROLLBAR_MIN_THUMB: f32 = 26.0;
pub const REF_SCROLLBAR_TRACK_INSET_Y: f32 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefItemKind {
    Term,
    History,
    PastedText,
    LocalImage,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LexiconRef {
    pub kind: RefItemKind,
    pub label: String,
    #[serde(default)]
    pub term: Option<String>,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub image_path: Option<String>,
    #[serde(default)]
    pub source_thread_id: Option<String>,
    #[serde(default)]
    pub source_turn_id: Option<String>,
}

impl LexiconRef {
    pub fn from_archived(entry: &ArchivedTerm) -> Self {
        Self {
            kind: RefItemKind::Term,
            label: entry.term_zh.clone(),
            term: Some(entry.term_zh.clone()),
            text: entry.latest_answer.one_liner.clone(),
            image_path: None,
            source_thread_id: None,
            source_turn_id: None,
        }
    }

    pub fn from_pasted_text(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let label: String = trimmed
            .replace(['\r', '\n'], " ")
            .chars()
            .take(20)
            .collect();
        Some(Self {
            kind: RefItemKind::PastedText,
            label,
            term: None,
            text: trimmed.to_string(),
            image_path: None,
            source_thread_id: None,
            source_turn_id: None,
        })
    }

    pub fn from_local_image(path: &std::path::Path) -> Option<Self> {
        if !is_supported_image_path(path) {
            return None;
        }
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("本地图片")
            .to_string();
        Some(Self {
            kind: RefItemKind::LocalImage,
            label,
            term: None,
            text: path.to_string_lossy().to_string(),
            image_path: Some(path.to_string_lossy().to_string()),
            source_thread_id: None,
            source_turn_id: None,
        })
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.label == other.label
            && self.text == other.text
            && self.image_path == other.image_path
    }
}

pub fn is_supported_image_path(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefScope {
    All,
    Terms,
    History,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MentionToken {
    pub start: usize,
    pub end: usize,
    pub query: String,
}

/// 严格对齐原型 `syncMention`：在光标前识别 `@`/`＠`/`/`/`／` 触发的原句引用筛选区间。
pub fn detect_mention(text: &str, cursor_byte: usize) -> Option<MentionToken> {
    let end = cursor_byte.min(text.len());
    if !text.is_char_boundary(end) {
        return None;
    }
    let prefix = &text[..end];

    // 避免 URL 中输入 `/` 误触发
    let lower_prefix = prefix.to_ascii_lowercase();
    if let Some(http_idx) = lower_prefix
        .rfind("https://")
        .or_else(|| lower_prefix.rfind("http://"))
    {
        if !prefix[http_idx..].chars().any(char::is_whitespace) {
            return None;
        }
    }

    // 从光标向前扫描合法 query 字符，最多 50 个 Unicode 字符
    let mut scan = end;
    let mut query_chars = 0usize;
    let mut trigger_start: Option<usize> = None;

    for (idx, ch) in prefix.char_indices().rev() {
        if matches!(ch, '@' | '＠' | '/' | '／') {
            trigger_start = Some(idx);
            break;
        }
        if is_mention_terminator(ch) || query_chars >= 50 {
            return None;
        }
        scan = idx;
        query_chars += 1;
    }

    let start = trigger_start?;

    // 触发符前一个字符不可是邮箱/数字/路径/域名连接字符
    if let Some(prev_ch) = prefix[..start].chars().next_back() {
        if prev_ch.is_ascii_alphanumeric()
            || matches!(
                prev_ch,
                '_' | '.' | '@' | '＠' | '/' | '／' | ':' | '％' | '%' | '+' | '-'
            )
        {
            return None;
        }
    }

    let query = if scan <= end && start < end {
        let after_trigger = start + prefix[start..].chars().next()?.len_utf8();
        prefix[after_trigger..end].to_string()
    } else {
        String::new()
    };

    Some(MentionToken { start, end, query })
}

fn is_mention_terminator(ch: char) -> bool {
    ch.is_whitespace()
        || matches!(
            ch,
            '@' | '＠'
                | '/'
                | '／'
                | '，'
                | '。'
                | '！'
                | '？'
                | '、'
                | '：'
                | '；'
                | ','
                | '.'
                | '!'
                | '?'
                | ';'
                | ':'
                | '（'
                | '）'
                | '('
                | ')'
        )
}

/// 选中引用后仅移除 `[mention.start..mention.end]`，保留句中前后文与光标位置。
pub fn apply_mention_removal(text: &str, mention: &MentionToken) -> (String, usize) {
    let start = mention.start.min(text.len());
    let end = mention.end.min(text.len()).max(start);
    if !text.is_char_boundary(start) || !text.is_char_boundary(end) {
        return (text.to_string(), text.len());
    }
    let mut next = String::with_capacity(text.len() - (end - start));
    next.push_str(&text[..start]);
    next.push_str(&text[end..]);
    (next, start)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefCandidate {
    pub item: LexiconRef,
    pub meta: String,
    pub pinyin_keys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefFilterOutput {
    pub query_empty: bool,
    pub suggest_heading: Option<&'static str>,
    pub show_scope_tabs: bool,
    pub items: Vec<RefCandidate>,
    pub initial_cursor: Option<usize>,
}

pub fn build_pinyin_tokens(text: &str) -> (String, String) {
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
            full.push(ch.to_ascii_lowercase());
            abbr.push(ch.to_ascii_lowercase());
        }
    }
    (full, abbr)
}

pub fn text_matches_query(haystack_parts: &[&str], query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    for part in haystack_parts {
        if part.is_empty() {
            continue;
        }
        if part.to_lowercase().contains(query_lower) {
            return true;
        }
        let (full, abbr) = build_pinyin_tokens(part);
        if (!full.is_empty() && full.contains(query_lower))
            || (!abbr.is_empty() && abbr.contains(query_lower))
        {
            return true;
        }
    }
    false
}

/// 严格对齐原型最新 `filterRefs()`：
/// - 空搜：隐藏范围 Tab，显示「相关术语」或「最近问答」，最多 2 条，不预选（`initial_cursor = None`）
/// - 有输入：展开并按「精确 > 前缀 > 拼音前缀 > 包含」及草稿相关度排序，有结果时预选第 0 条
pub fn filter_refs(
    raw_query: &str,
    draft_text: &str,
    mention: Option<&MentionToken>,
    scope: RefScope,
    archived: &[ArchivedTerm],
    threads: &[LexiconThread],
) -> RefFilterOutput {
    let q = raw_query
        .trim()
        .trim_start_matches(['@', '＠', '/', '／'])
        .trim()
        .to_lowercase();

    let effective_draft = match mention {
        Some(m) if m.start <= m.end && m.end <= draft_text.len() => {
            let mut s = String::with_capacity(draft_text.len());
            s.push_str(&draft_text[..m.start]);
            s.push_str(&draft_text[m.end..]);
            s.to_lowercase()
        }
        _ => draft_text.to_lowercase(),
    };

    let archive_by_name = |term_name: &str| -> Option<&ArchivedTerm> {
        archived
            .iter()
            .find(|e| e.term_zh.eq_ignore_ascii_case(term_name))
    };

    let relevance = |cand: &RefCandidate| -> usize {
        let Some(term_name) = cand.item.term.as_deref() else {
            return 0;
        };
        let mut score = if !term_name.is_empty() && effective_draft.contains(&term_name.to_lowercase())
        {
            6
        } else {
            0
        };
        if let Some(entry) = archive_by_name(term_name) {
            for hint in entry
                .tags
                .iter()
                .chain(entry.projects.iter())
                .chain(entry.path.iter())
            {
                let h = hint.to_lowercase();
                if h.is_empty() {
                    continue;
                }
                if effective_draft.contains(&h) {
                    score += 2;
                } else {
                    let prefix_2: String = h.chars().take(2).collect();
                    if h.chars().count() > 2 && effective_draft.contains(&prefix_2) {
                        score += 1;
                    }
                }
            }
        }
        score
    };

    let rank = |cand: &RefCandidate| -> u8 {
        if q.is_empty() {
            return 0;
        }
        let label = cand.item.label.to_lowercase();
        if label == q {
            return 4;
        }
        if label.starts_with(&q) {
            return 3;
        }
        if cand.pinyin_keys.iter().any(|k| !k.is_empty() && k.starts_with(&q)) {
            return 2;
        }
        if label.contains(&q) || cand.pinyin_keys.iter().any(|k| !k.is_empty() && k.contains(&q)) {
            return 1;
        }
        0
    };

    // 1. 已归档术语（最近更新优先）
    let mut saved_candidates: Vec<RefCandidate> = archived
        .iter()
        .filter(|entry| {
            if q.is_empty() {
                return true;
            }
            let mut parts: Vec<&str> = vec![
                &entry.term_zh,
                &entry.term_en,
                &entry.latest_answer.one_liner,
                &entry.note,
                &entry.path[0],
                &entry.path[1],
                &entry.path[2],
            ];
            for t in &entry.tags {
                parts.push(t);
            }
            for p in &entry.projects {
                parts.push(p);
            }
            for lt in &entry.linked_turns {
                parts.push(&lt.turn.q);
            }
            text_matches_query(&parts, &q)
        })
        .map(|entry| {
            let (full, abbr) = build_pinyin_tokens(&entry.term_zh);
            let mut pinyin_keys = vec![full, abbr];
            if !entry.term_en.trim().is_empty() {
                pinyin_keys.push(entry.term_en.to_lowercase());
            }
            RefCandidate {
                item: LexiconRef::from_archived(entry),
                meta: entry.path[2].clone(),
                pinyin_keys,
            }
        })
        .collect();

    // 2. 历史问答（只含 kind == Answer 的真实问答，最新优先）
    let mut history_candidates: Vec<RefCandidate> = Vec::new();
    for thread in threads.iter() {
        for turn in thread.turns.iter().rev() {
            let Some(LexiconTurnResult::Answer(ans)) = &turn.result else {
                continue;
            };
            if !q.is_empty() {
                let parts = [
                    turn.q.as_str(),
                    ans.term_zh.as_str(),
                    ans.term_en.as_str(),
                    ans.one_liner.as_str(),
                ];
                if !text_matches_query(&parts, &q) {
                    continue;
                }
            }
            let (q_full, q_abbr) = build_pinyin_tokens(&turn.q);
            let (t_full, t_abbr) = build_pinyin_tokens(&ans.term_zh);
            history_candidates.push(RefCandidate {
                item: LexiconRef {
                    kind: RefItemKind::History,
                    label: turn.q.split_whitespace().collect::<Vec<_>>().join(" "),
                    term: Some(ans.term_zh.clone()),
                    text: ans.one_liner.clone(),
                    image_path: None,
                    source_thread_id: Some(thread.id.clone()),
                    source_turn_id: Some(turn.id.clone()),
                },
                meta: ans.term_zh.clone(),
                pinyin_keys: vec![q_full, q_abbr, t_full, t_abbr, ans.term_en.to_lowercase()],
            });
        }
    }

    if q.is_empty() {
        let mut related: Vec<(usize, RefCandidate)> = saved_candidates
            .drain(..)
            .filter_map(|c| {
                let rel = relevance(&c);
                (rel > 0).then_some((rel, c))
            })
            .collect();
        related.sort_by(|a, b| b.0.cmp(&a.0));

        let (heading, items) = if !related.is_empty() {
            (
                "相关术语",
                related.into_iter().take(2).map(|(_, c)| c).collect(),
            )
        } else {
            ("最近问答", history_candidates.into_iter().take(2).collect())
        };

        return RefFilterOutput {
            query_empty: true,
            suggest_heading: Some(heading),
            show_scope_tabs: false,
            items,
            initial_cursor: None,
        };
    }

    let mut combined: Vec<RefCandidate> = match scope {
        RefScope::All => {
            saved_candidates.extend(history_candidates);
            saved_candidates
        }
        RefScope::Terms => saved_candidates,
        RefScope::History => history_candidates,
    };

    combined.sort_by(|a, b| {
        rank(b)
            .cmp(&rank(a))
            .then_with(|| relevance(b).cmp(&relevance(a)))
    });

    let initial_cursor = if combined.is_empty() { None } else { Some(0) };

    RefFilterOutput {
        query_empty: false,
        suggest_heading: None,
        show_scope_tabs: true,
        items: combined,
        initial_cursor,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarMetrics {
    pub viewport_height: f32,
    pub content_height: f32,
    pub max_scroll: f32,
    pub thumb_top: f32,
    pub thumb_height: f32,
    pub hit_width: f32,
    pub idle_thumb_width: f32,
    pub active_thumb_width: f32,
}

/// 仅在列表溢出时返回滚动条几何参数：
/// - 16px 固定操作热区
/// - 平时 4px 视觉宽度，悬停/拖动 10px 视觉宽度（在 16px 内居中，不挤占文本列，零跳动）
/// - 最小滑块高度 26px
pub fn compute_scrollbar_metrics(
    item_count: usize,
    row_height: f32,
    viewport_height: f32,
    scroll_top: f32,
) -> Option<ScrollbarMetrics> {
    let content_height = item_count as f32 * row_height;
    let max_scroll = content_height - viewport_height;
    if max_scroll <= 0.5 || viewport_height <= 1.0 {
        return None;
    }
    let track_height = (viewport_height - REF_SCROLLBAR_TRACK_INSET_Y * 2.0).max(1.0);
    let proportional = (viewport_height / content_height) * track_height;
    let thumb_height = proportional
        .clamp(REF_SCROLLBAR_MIN_THUMB, track_height);
    let usable_travel = (track_height - thumb_height).max(0.0);
    let clamped_scroll = scroll_top.clamp(0.0, max_scroll);
    let ratio = if max_scroll > 0.0 {
        clamped_scroll / max_scroll
    } else {
        0.0
    };
    let thumb_top = REF_SCROLLBAR_TRACK_INSET_Y + ratio * usable_travel;

    Some(ScrollbarMetrics {
        viewport_height,
        content_height,
        max_scroll,
        thumb_top,
        thumb_height,
        hit_width: REF_SCROLLBAR_HIT_WIDTH,
        idle_thumb_width: REF_SCROLLBAR_IDLE_WIDTH,
        active_thumb_width: REF_SCROLLBAR_ACTIVE_WIDTH,
    })
}

/// 将轨道纵坐标（或拖动位移）映射回合法 `scroll_top`。
pub fn scroll_top_from_thumb_y(metrics: ScrollbarMetrics, thumb_top_desired: f32) -> f32 {
    let track_height = (metrics.viewport_height - REF_SCROLLBAR_TRACK_INSET_Y * 2.0).max(1.0);
    let usable_travel = (track_height - metrics.thumb_height).max(0.0);
    if usable_travel <= 0.001 {
        return 0.0;
    }
    let clamped = (thumb_top_desired - REF_SCROLLBAR_TRACK_INSET_Y).clamp(0.0, usable_travel);
    (clamped / usable_travel) * metrics.max_scroll
}

/// 严格对齐原型 `refVisible(i)`：整行必须在当前可视区内，否则不能被回车误引。
pub fn is_ref_row_visible(
    index: usize,
    row_height: f32,
    scroll_top: f32,
    viewport_height: f32,
) -> bool {
    let row_top = index as f32 * row_height;
    let row_bottom = row_top + row_height;
    row_top >= scroll_top - 1.0 && row_bottom <= scroll_top + viewport_height + 1.0
}

/// 严格对齐原型 `referenceKey` 上下键步进：
/// - 若当前无选中项（如空搜或滚动后已失焦），向下选可视区第一项，向上选可视区最后一项
/// - 若已有选中项，循环上下移动
pub fn step_ref_cursor(
    current: Option<usize>,
    down: bool,
    count: usize,
    row_height: f32,
    scroll_top: f32,
    viewport_height: f32,
) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match current {
        None => {
            if down {
                (0..count)
                    .find(|&i| is_ref_row_visible(i, row_height, scroll_top, viewport_height))
                    .or(Some(0))
            } else {
                (0..count)
                    .rev()
                    .find(|&i| is_ref_row_visible(i, row_height, scroll_top, viewport_height))
                    .or(Some(0))
            }
        }
        Some(c) => {
            let clamped = c.min(count - 1);
            Some(if down {
                (clamped + 1) % count
            } else {
                (clamped + count - 1) % count
            })
        }
    }
}

/// 最小滚动量确保目标行完全可见（对应 `scrollIntoView({ block: 'nearest' })`）。
pub fn scroll_top_for_nearest(
    index: usize,
    count: usize,
    row_height: f32,
    scroll_top: f32,
    viewport_height: f32,
) -> f32 {
    let max_scroll = (count as f32 * row_height - viewport_height).max(0.0);
    let mut next = scroll_top.clamp(0.0, max_scroll);
    let row_top = index as f32 * row_height;
    let row_bottom = row_top + row_height;
    if row_top < next {
        next = row_top;
    } else if row_bottom > next + viewport_height {
        next = row_bottom - viewport_height;
    }
    next.clamp(0.0, max_scroll)
}
