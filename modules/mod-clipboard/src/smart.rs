use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClipboardKind {
    PlainText,
    Json,
    Timestamp,
    Url,
    Color,
    Image,
}

impl ClipboardKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PlainText => "text",
            Self::Json => "json",
            Self::Timestamp => "timestamp",
            Self::Url => "url",
            Self::Color => "color",
            Self::Image => "image",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s {
            "json" => Self::Json,
            "timestamp" => Self::Timestamp,
            "url" => Self::Url,
            "color" => Self::Color,
            "image" => Self::Image,
            _ => Self::PlainText,
        }
    }

    pub fn badge(self) -> &'static str {
        match self {
            Self::PlainText => "文本",
            Self::Json => "JSON",
            Self::Timestamp => "时间戳",
            Self::Url => "链接",
            Self::Color => "色值",
            Self::Image => "图片",
        }
    }
}

/// 隐私护栏：命中高熵凭据/私钥/Token 时强制拦截（不记录、不预览、不秒荐）。
pub fn looks_like_secret(text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains("-----BEGIN ") && trimmed.contains("PRIVATE KEY-----") {
        return true;
    }
    for token in trimmed.split_whitespace() {
        let clean = token.trim_matches(|c| matches!(c, '"' | '\'' | ',' | ';' | '`'));
        if (clean.starts_with("sk-") && clean.len() >= 24)
            || (clean.starts_with("ghp_") && clean.len() >= 24)
            || (clean.starts_with("github_pat_") && clean.len() >= 24)
            || (clean.starts_with("AKIA") && clean.len() == 20)
        {
            return true;
        }
        if let Some(scheme_pos) = clean.find("://") {
            let rest = &clean[scheme_pos + 3..];
            if let Some(at_pos) = rest.find('@') {
                let auth = &rest[..at_pos];
                if auth.contains(':') && !auth.starts_with(':') {
                    return true;
                }
            }
        }
    }
    trimmed.starts_with("Bearer ") && trimmed.len() >= 28
}

pub fn classify_content(text: &str) -> ClipboardKind {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ClipboardKind::PlainText;
    }
    if (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed.contains(char::is_whitespace)
        && trimmed.len() <= 2048
    {
        return ClipboardKind::Url;
    }
    if parse_unix_timestamp(trimmed).is_some() {
        return ClipboardKind::Timestamp;
    }
    if parse_and_convert_color(trimmed).is_some() {
        return ClipboardKind::Color;
    }
    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        return ClipboardKind::Json;
    }
    ClipboardKind::PlainText
}

pub fn format_json_pretty(text: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    serde_json::to_string_pretty(&val).ok()
}

pub fn format_json_compact(text: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(text.trim()).ok()?;
    serde_json::to_string(&val).ok()
}

/// 解析 `#RGB`、`#RRGGBB`、`#RRGGBBAA`、`rgb(r, g, b)`、`rgba(r, g, b, a)` 为 `[r, g, b, a]`。
pub fn parse_color_rgba(text: &str) -> Option<[u8; 4]> {
    let trimmed = text.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if !hex.is_ascii() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        return match hex.len() {
            3 => {
                let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
                Some([r, g, b, 255])
            }
            6 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                Some([r, g, b, 255])
            }
            8 => {
                let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
                let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
                let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
                let a = u8::from_str_radix(&hex[6..8], 16).ok()?;
                Some([r, g, b, a])
            }
            _ => None,
        };
    }

    if trimmed.ends_with(')') && trimmed.len() >= 10 {
        if let Some(prefix) = trimmed.get(..5)
            && prefix.eq_ignore_ascii_case("rgba(")
        {
            let inner = &trimmed[5..trimmed.len() - 1];
            let parts: Vec<&str> = inner.split(',').collect();
            if parts.len() != 4 {
                return None;
            }
            let r = parse_u8_channel(parts[0])?;
            let g = parse_u8_channel(parts[1])?;
            let b = parse_u8_channel(parts[2])?;
            let a = parse_alpha_channel(parts[3])?;
            return Some([r, g, b, (a * 255.0).round().clamp(0.0, 255.0) as u8]);
        }
        if let Some(prefix) = trimmed.get(..4)
            && prefix.eq_ignore_ascii_case("rgb(")
        {
            let inner = &trimmed[4..trimmed.len() - 1];
            let parts: Vec<&str> = inner.split(',').collect();
            if parts.len() != 3 {
                return None;
            }
            let r = parse_u8_channel(parts[0])?;
            let g = parse_u8_channel(parts[1])?;
            let b = parse_u8_channel(parts[2])?;
            return Some([r, g, b, 255]);
        }
    }

    None
}

/// 将 `[r, g, b, a]` 拼装为 `0xRRGGBBAA`（供 GPUI `rgba(...)` 渲染色块）。
pub fn color_rgba_to_u32(c: [u8; 4]) -> u32 {
    ((c[0] as u32) << 24) | ((c[1] as u32) << 16) | ((c[2] as u32) << 8) | (c[3] as u32)
}

/// 识别 `#RGB`、`#RRGGBB`、`#RRGGBBAA`、`rgb(r, g, b)`、`rgba(r, g, b, a)` 并返回 `(规范化原格式, 互转目标格式)`。
pub fn parse_and_convert_color(text: &str) -> Option<(String, String)> {
    let [r, g, b, a] = parse_color_rgba(text)?;
    let trimmed = text.trim();
    if let Some(hex) = trimmed.strip_prefix('#') {
        if hex.len() == 8 {
            let a_clean = ((a as f64 / 255.0) * 1000.0).round() / 1000.0;
            return Some((
                format!("#{:02X}{:02X}{:02X}{:02X}", r, g, b, a),
                format!("rgba({r}, {g}, {b}, {a_clean})"),
            ));
        }
        return Some((
            format!("#{:02X}{:02X}{:02X}", r, g, b),
            format!("rgb({r}, {g}, {b})"),
        ));
    }

    if trimmed
        .get(..5)
        .is_some_and(|p| p.eq_ignore_ascii_case("rgba("))
    {
        let inner = &trimmed[5..trimmed.len() - 1];
        let a_raw = inner.split(',').nth(3)?.trim();
        let a_clean = (parse_alpha_channel(a_raw)? * 1000.0).round() / 1000.0;
        return Some((
            format!("rgba({r}, {g}, {b}, {a_clean})"),
            format!("#{:02X}{:02X}{:02X}", r, g, b),
        ));
    }

    Some((
        format!("rgb({r}, {g}, {b})"),
        format!("#{:02X}{:02X}{:02X}", r, g, b),
    ))
}

fn parse_u8_channel(s: &str) -> Option<u8> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<u8>().ok()
}

fn parse_alpha_channel(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    let val: f64 = t.parse().ok()?;
    if val.is_finite() && (0.0..=1.0).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// 识别 10 位秒级或 13 位毫秒级 Unix 时间戳（2001~2100 年区间），输出清晰可读时间（UTC+8）。
pub fn parse_unix_timestamp(text: &str) -> Option<(i64, String)> {
    let trimmed = text.trim();
    if !(trimmed.len() == 10 || trimmed.len() == 13)
        || !trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let raw: i64 = trimmed.parse().ok()?;
    let (secs, millis_opt) = if trimmed.len() == 13 {
        (raw / 1000, Some(raw % 1000))
    } else {
        (raw, None)
    };

    // 合理区间：2001-09-09 ~ 2100-01-01，防止普通订单号/手机号误判
    if !(1_000_000_000..=4_102_444_800).contains(&secs) {
        return None;
    }

    // 东八区（UTC+8）展示
    let tz_offset = 8 * 3600;
    let local_secs = secs + tz_offset;
    let days = local_secs.div_euclid(86_400);
    let sec_of_day = local_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = sec_of_day / 3600;
    let min = (sec_of_day % 3600) / 60;
    let sec = sec_of_day % 60;

    let formatted = match millis_opt {
        Some(ms) => format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}.{ms:03}"),
        None => format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02}"),
    };
    Some((secs, formatted))
}

/// Howard Hinnant 公历转换算法（零外部日期库依赖，精确处理所有闰年）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

pub fn make_preview_line(text: &str) -> String {
    let collapsed = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= 72 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        "(空白文本)".into()
    } else {
        out
    }
}
