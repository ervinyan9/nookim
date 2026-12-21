use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};
use pinyin::ToPinyin;

/// 中英文混合模糊打分：同时匹配原文、中文全拼与首字母简拼。
pub fn fuzzy_match_score(query: &str, candidate: &str) -> Option<u32> {
    let q = query.trim();
    if q.is_empty() {
        return Some(100);
    }

    let mut matcher = Matcher::new(Config::DEFAULT);
    let pattern = Pattern::parse(q, CaseMatching::Ignore, Normalization::Smart);
    let mut buf = Vec::new();

    let direct = pattern.score(Utf32Str::new(candidate, &mut buf), &mut matcher);

    let (full_py, abbr_py) = build_pinyin_keys(candidate);
    let mut best = direct;
    if !full_py.is_empty() {
        buf.clear();
        if let Some(s) = pattern.score(Utf32Str::new(&full_py, &mut buf), &mut matcher) {
            best = Some(best.map_or(s, |cur| cur.max(s)));
        }
    }
    if !abbr_py.is_empty() {
        buf.clear();
        if let Some(s) = pattern.score(Utf32Str::new(&abbr_py, &mut buf), &mut matcher) {
            let boosted = s.saturating_add(10);
            best = Some(best.map_or(boosted, |cur| cur.max(boosted)));
        }
    }

    best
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
            full.push(ch);
            abbr.push(ch);
        }
    }
    (full, abbr)
}
