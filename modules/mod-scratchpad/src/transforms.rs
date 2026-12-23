use std::collections::HashSet;
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ScratchpadStats {
    pub chars: usize,
    pub chars_no_space: usize,
    pub words: usize,
    pub lines: usize,
    pub bytes: usize,
}

fn is_cjk_word_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2A6DF
            | 0x2A700..=0x2B73F
            | 0x2B740..=0x2B81F
            | 0x2B820..=0x2CEAF
            | 0x2CEB0..=0x2EBEF
    )
}

pub fn compute_stats(text: &str) -> ScratchpadStats {
    let mut chars = 0usize;
    let mut chars_no_space = 0usize;
    let mut words = 0usize;
    let mut in_latin_word = false;

    for c in text.chars() {
        chars += 1;
        if !c.is_whitespace() {
            chars_no_space += 1;
        }
        if is_cjk_word_char(c) {
            if in_latin_word {
                in_latin_word = false;
            }
            words += 1;
        } else if c.is_alphanumeric() || matches!(c, '_' | '\'') {
            if !in_latin_word {
                words += 1;
                in_latin_word = true;
            }
        } else {
            in_latin_word = false;
        }
    }

    let lines = if text.is_empty() {
        0
    } else {
        text.lines().count()
    };

    ScratchpadStats {
        chars,
        chars_no_space,
        words,
        lines,
        bytes: text.len(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ContextAction {
    JsonFormat,
    JsonMinify,
    Base64Decode,
    Base64Encode,
    UrlDecode,
    UrlEncode,
    UnicodeDecode,
    UnicodeEncode,
    TimestampToDate,
    CurrentTimestamp,
    JwtDecode,
    DedupeLines,
    SortLinesAsc,
    SortLinesDesc,
    TrimLines,
    RemoveEmptyLines,
    UpperCase,
    LowerCase,
}

impl ContextAction {
    pub fn id(&self) -> &'static str {
        match self {
            Self::JsonFormat => "json.format",
            Self::JsonMinify => "json.minify",
            Self::Base64Decode => "base64.decode",
            Self::Base64Encode => "base64.encode",
            Self::UrlDecode => "url.decode",
            Self::UrlEncode => "url.encode",
            Self::UnicodeDecode => "unicode.decode",
            Self::UnicodeEncode => "unicode.encode",
            Self::TimestampToDate => "timestamp.to_date",
            Self::CurrentTimestamp => "timestamp.now",
            Self::JwtDecode => "jwt.decode",
            Self::DedupeLines => "lines.dedupe",
            Self::SortLinesAsc => "lines.sort_asc",
            Self::SortLinesDesc => "lines.sort_desc",
            Self::TrimLines => "lines.trim",
            Self::RemoveEmptyLines => "lines.remove_empty",
            Self::UpperCase => "case.upper",
            Self::LowerCase => "case.lower",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::JsonFormat => "格式化 JSON",
            Self::JsonMinify => "压缩 JSON",
            Self::Base64Decode => "Base64 解码",
            Self::Base64Encode => "Base64 编码",
            Self::UrlDecode => "URL 解码",
            Self::UrlEncode => "URL 编码",
            Self::UnicodeDecode => "Unicode 解码",
            Self::UnicodeEncode => "Unicode 编码",
            Self::TimestampToDate => "时间戳转日期",
            Self::CurrentTimestamp => "当前时间戳",
            Self::JwtDecode => "解析 JWT",
            Self::DedupeLines => "行去重",
            Self::SortLinesAsc => "行升序排列",
            Self::SortLinesDesc => "行降序排列",
            Self::TrimLines => "去除行首尾空白",
            Self::RemoveEmptyLines => "移除空行",
            Self::UpperCase => "转为大写",
            Self::LowerCase => "转为小写",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JsonErrorInfo {
    pub message: String,
    pub line: usize,
    pub column: usize,
}

impl fmt::Display for JsonErrorInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "JSON 语法错误（第 {} 行第 {} 列）：{}",
            self.line, self.column, self.message
        )
    }
}

impl std::error::Error for JsonErrorInfo {}

fn parse_json_value(text: &str) -> Result<Value, JsonErrorInfo> {
    if text.trim().is_empty() {
        return Err(JsonErrorInfo {
            message: "JSON 内容为空".into(),
            line: 1,
            column: 1,
        });
    }
    serde_json::from_str::<Value>(text).map_err(|err| JsonErrorInfo {
        message: err.to_string(),
        line: err.line(),
        column: err.column(),
    })
}

pub fn format_json(text: &str) -> Result<String, JsonErrorInfo> {
    let value = parse_json_value(text)?;
    serde_json::to_string_pretty(&value).map_err(|err| JsonErrorInfo {
        message: err.to_string(),
        line: 1,
        column: 1,
    })
}

pub fn minify_json(text: &str) -> Result<String, JsonErrorInfo> {
    let value = parse_json_value(text)?;
    serde_json::to_string(&value).map_err(|err| JsonErrorInfo {
        message: err.to_string(),
        line: 1,
        column: 1,
    })
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn base64_encode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;

        out.push(B64_ALPHABET[((n >> 18) & 0x3F) as usize] as char);
        out.push(B64_ALPHABET[((n >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(B64_ALPHABET[((n >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(B64_ALPHABET[(n & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn decode_b64_byte(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' | b'-' => Some(62),
        b'/' | b'_' => Some(63),
        _ => None,
    }
}

pub fn base64_decode(text: &str) -> Result<String, String> {
    let filtered: Vec<u8> = text
        .bytes()
        .filter(|b| !b.is_ascii_whitespace())
        .collect();
    if filtered.is_empty() {
        return Ok(String::new());
    }

    let mut pad_count = 0usize;
    let mut seen_pad = false;
    let mut vals = Vec::with_capacity(filtered.len());

    for &b in &filtered {
        if b == b'=' {
            seen_pad = true;
            pad_count += 1;
            if pad_count > 2 {
                return Err("Base64 填充符 '=' 过多".into());
            }
            continue;
        }
        if seen_pad {
            return Err("Base64 填充符 '=' 只能出现在末尾".into());
        }
        let v = decode_b64_byte(b)
            .ok_or_else(|| format!("包含非法 Base64 字符：'{}'", b as char))?;
        vals.push(v);
    }

    if pad_count > 0 && (vals.len() + pad_count) % 4 != 0 {
        return Err("Base64 填充长度无效".into());
    }
    if vals.len() % 4 == 1 {
        return Err("Base64 长度无效".into());
    }

    let mut bytes = Vec::with_capacity((vals.len() * 3) / 4);
    for chunk in vals.chunks(4) {
        match chunk.len() {
            4 => {
                let n = ((chunk[0] as u32) << 18)
                    | ((chunk[1] as u32) << 12)
                    | ((chunk[2] as u32) << 6)
                    | (chunk[3] as u32);
                bytes.push((n >> 16) as u8);
                bytes.push((n >> 8) as u8);
                bytes.push(n as u8);
            }
            3 => {
                let n = ((chunk[0] as u32) << 18)
                    | ((chunk[1] as u32) << 12)
                    | ((chunk[2] as u32) << 6);
                bytes.push((n >> 16) as u8);
                bytes.push((n >> 8) as u8);
            }
            2 => {
                let n = ((chunk[0] as u32) << 18) | ((chunk[1] as u32) << 12);
                bytes.push((n >> 16) as u8);
            }
            _ => return Err("Base64 长度无效".into()),
        }
    }

    String::from_utf8(bytes).map_err(|err| format!("解码结果不是有效的 UTF-8 文本：{err}"))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn url_encode(text: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0F) as usize] as char);
        }
    }
    out
}

pub fn url_decode(text: &str) -> Result<String, String> {
    let raw = text.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0usize;
    while i < raw.len() {
        match raw[i] {
            b'%' => {
                if i + 2 >= raw.len() {
                    return Err("URL 编码不完整：'%' 后缺少两位十六进制数".into());
                }
                let hi = hex_nibble(raw[i + 1])
                    .ok_or_else(|| "URL 编码包含非法十六进制字符".to_string())?;
                let lo = hex_nibble(raw[i + 2])
                    .ok_or_else(|| "URL 编码包含非法十六进制字符".to_string())?;
                out.push((hi << 4) | lo);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|err| format!("URL 解码结果不是有效的 UTF-8 文本：{err}"))
}

pub fn unicode_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut utf16 = [0u16; 2];
    for c in text.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            for unit in c.encode_utf16(&mut utf16) {
                out.push_str(&format!("\\u{unit:04x}"));
            }
        }
    }
    out
}

fn parse_hex4(bytes: &[u8], start: usize) -> Result<u16, String> {
    if start + 4 > bytes.len() {
        return Err("Unicode 转义序列不完整：\\u 后需要 4 位十六进制数".into());
    }
    let mut val = 0u16;
    for &b in &bytes[start..start + 4] {
        let nibble = hex_nibble(b)
            .ok_or_else(|| format!("Unicode 转义序列包含非法十六进制字符：'{}'", b as char))?;
        val = (val << 4) | nibble as u16;
    }
    Ok(val)
}

pub fn unicode_decode(text: &str) -> Result<String, String> {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'u' {
            let unit = parse_hex4(bytes, i + 2)?;
            i += 6;

            if (0xD800..=0xDBFF).contains(&unit) {
                if i + 6 > bytes.len() || bytes[i] != b'\\' || bytes[i + 1] != b'u' {
                    return Err("Unicode 代理对缺失低代理项".into());
                }
                let low = parse_hex4(bytes, i + 2)?;
                if !(0xDC00..=0xDFFF).contains(&low) {
                    return Err("Unicode 高代理项后不是有效的低代理项".into());
                }
                i += 6;
                let code_point =
                    0x10000 + (((unit as u32) - 0xD800) << 10) + ((low as u32) - 0xDC00);
                let ch = char::from_u32(code_point)
                    .ok_or_else(|| format!("无效的 Unicode 码点：U+{code_point:X}"))?;
                out.push(ch);
            } else if (0xDC00..=0xDFFF).contains(&unit) {
                return Err("存在未配对的 Unicode 低代理项".into());
            } else {
                let ch = char::from_u32(unit as u32)
                    .ok_or_else(|| format!("无效的 Unicode 码点：U+{unit:04X}"))?;
                out.push(ch);
            }
        } else {
            let ch = text[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }

    Ok(out)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

fn format_unix_datetime(secs: i64, millis: Option<u32>, offset_secs: i64) -> Result<String, String> {
    let shifted = secs
        .checked_add(offset_secs)
        .ok_or_else(|| "时间戳超出可表示范围".to_string())?;
    if !(-62_135_596_800..=253_402_300_799).contains(&shifted) {
        return Err("时间戳超出年份 0000–9999 范围".into());
    }
    let days = shifted.div_euclid(86_400);
    let secs_of_day = shifted.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;

    match millis {
        Some(ms) => Ok(format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}.{ms:03}"
        )),
        None => Ok(format!(
            "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02}"
        )),
    }
}

fn current_unix_millis() -> i128 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i128,
        Err(e) => -(e.duration().as_millis() as i128),
    }
}

fn current_unix_secs() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    }
}

fn format_duration_zh(abs_secs: u64) -> String {
    if abs_secs < 5 {
        return "刚刚".into();
    }
    if abs_secs < 60 {
        return format!("{abs_secs} 秒");
    }
    let mins = abs_secs / 60;
    if mins < 60 {
        return format!("{mins} 分钟");
    }
    let hours = mins / 60;
    if hours < 24 {
        return format!("{hours} 小时");
    }
    let days = hours / 24;
    if days < 365 {
        return format!("{days} 天");
    }
    let years = days / 365;
    let rem_days = days % 365;
    if rem_days == 0 {
        format!("{years} 年")
    } else {
        format!("{years} 年 {rem_days} 天")
    }
}

fn relative_time_note(target_secs: i64, now_secs: i64) -> String {
    let diff = target_secs as i128 - now_secs as i128;
    let abs = diff.unsigned_abs() as u64;
    if abs < 5 {
        return "刚刚".into();
    }
    let span = format_duration_zh(abs);
    if diff < 0 {
        format!("{span}前")
    } else {
        format!("{span}后")
    }
}

pub fn timestamp_to_readable(text: &str) -> Result<String, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("时间戳不能为空".into());
    }
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err("时间戳必须是纯数字（10 位秒或 13 位毫秒）".into());
    }

    let (secs, millis, unit) = if digits.len() == 13 {
        let ms: i64 = trimmed
            .parse()
            .map_err(|_| "毫秒时间戳超出范围".to_string())?;
        (
            ms.div_euclid(1000),
            Some(ms.rem_euclid(1000) as u32),
            "毫秒",
        )
    } else if digits.len() <= 11 {
        let s: i64 = trimmed
            .parse()
            .map_err(|_| "秒时间戳超出范围".to_string())?;
        (s, None, "秒")
    } else {
        return Err("仅支持 10 位秒级或 13 位毫秒级时间戳".into());
    };

    let utc = format_unix_datetime(secs, millis, 0)?;
    let cst = format_unix_datetime(secs, millis, 8 * 3600)?;
    let rel = relative_time_note(secs, current_unix_secs());

    Ok(format!(
        "输入: {trimmed} ({unit})\nUTC: {utc}Z\n北京时间 (UTC+8): {cst} +08:00\n相对时间: {rel}"
    ))
}

pub fn current_timestamp_summary() -> String {
    let ms = current_unix_millis();
    let secs = (ms.div_euclid(1000)) as i64;
    let ms_rem = (ms.rem_euclid(1000)) as u32;
    let iso = format_unix_datetime(secs, Some(ms_rem), 0)
        .map(|s| format!("{}Z", s.replace(' ', "T")))
        .unwrap_or_else(|_| "N/A".into());
    format!("秒: {secs}\n毫秒: {ms}\nISO UTC: {iso}")
}

pub fn decode_jwt(token: &str) -> Result<String, String> {
    let trimmed = token.trim();
    let raw = match trimmed.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bearer ") => trimmed[7..].trim(),
        _ => trimmed,
    };

    let parts: Vec<&str> = raw.split('.').collect();
    if parts.len() != 3 || parts[0].is_empty() || parts[1].is_empty() {
        return Err("JWT 必须包含由 '.' 分隔的三段（header.payload.signature）".into());
    }

    let header_str = base64_decode(parts[0]).map_err(|e| format!("JWT Header 解码失败：{e}"))?;
    let payload_str = base64_decode(parts[1]).map_err(|e| format!("JWT Payload 解码失败：{e}"))?;

    let header_val: Value = serde_json::from_str(&header_str)
        .map_err(|e| format!("JWT Header 不是合法 JSON：{e}"))?;
    let payload_val: Value = serde_json::from_str(&payload_str)
        .map_err(|e| format!("JWT Payload 不是合法 JSON：{e}"))?;

    let header_pretty = serde_json::to_string_pretty(&header_val).map_err(|e| e.to_string())?;
    let payload_pretty = serde_json::to_string_pretty(&payload_val).map_err(|e| e.to_string())?;

    let now = current_unix_secs();
    let exp_note = match payload_val.get("exp").and_then(Value::as_i64) {
        Some(exp) => {
            let exp_utc = format_unix_datetime(exp, None, 0).unwrap_or_else(|_| exp.to_string());
            let rel = relative_time_note(exp, now);
            if exp <= now {
                format!("已过期（exp: {exp_utc}Z，{rel}）")
            } else {
                format!("有效（exp: {exp_utc}Z，{rel}过期）")
            }
        }
        None => "未包含 exp 过期时间字段".into(),
    };

    Ok(format!(
        "状态: {exp_note}（仅只读解析，未校验签名）\n\nHeader:\n{header_pretty}\n\nPayload:\n{payload_pretty}"
    ))
}

pub fn dedupe_lines(text: &str) -> String {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for line in text.lines() {
        if seen.insert(line) {
            out.push(line);
        }
    }
    out.join("\n")
}

pub fn sort_lines(text: &str, ascending: bool) -> String {
    let mut lines: Vec<&str> = text.lines().collect();
    lines.sort();
    if !ascending {
        lines.reverse();
    }
    lines.join("\n")
}

pub fn trim_lines(text: &str) -> String {
    text.lines().map(str::trim).collect::<Vec<_>>().join("\n")
}

pub fn remove_empty_lines(text: &str) -> String {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn contains_url_percent_encoding(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'%'
            && hex_nibble(bytes[i + 1]).is_some()
            && hex_nibble(bytes[i + 2]).is_some()
        {
            return true;
        }
        i += 1;
    }
    false
}

fn contains_unicode_escape(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 5 < bytes.len() {
        if bytes[i] == b'\\'
            && bytes[i + 1] == b'u'
            && bytes[i + 2..i + 6].iter().all(|b| hex_nibble(*b).is_some())
        {
            return true;
        }
        i += 1;
    }
    false
}

fn looks_like_timestamp(trimmed: &str) -> bool {
    let digits = trimmed.strip_prefix('-').unwrap_or(trimmed);
    (digits.len() == 10 || digits.len() == 13) && digits.bytes().all(|b| b.is_ascii_digit())
}

fn looks_like_jwt(trimmed: &str) -> bool {
    let raw = match trimmed.get(..7) {
        Some(prefix) if prefix.eq_ignore_ascii_case("bearer ") => trimmed[7..].trim(),
        _ => trimmed,
    };
    let mut parts = raw.split('.');
    let (Some(h), Some(p), Some(_s), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if h.is_empty() || p.is_empty() {
        return false;
    }
    matches!(
        (
            base64_decode(h).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()),
            base64_decode(p).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()),
        ),
        (Some(Value::Object(_)), Some(Value::Object(_)))
    )
}

fn looks_like_base64(trimmed: &str) -> bool {
    if trimmed.len() < 4 || trimmed.bytes().any(|b| b.is_ascii_whitespace()) {
        return false;
    }
    let has_padding = trimmed.ends_with('=');
    let has_b64_symbol = trimmed
        .bytes()
        .any(|b| matches!(b, b'+' | b'/' | b'-' | b'_'));
    let has_upper = trimmed.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = trimmed.bytes().any(|b| b.is_ascii_lowercase());
    let has_digit = trimmed.bytes().any(|b| b.is_ascii_digit());
    let looks_encoded = has_padding
        || has_b64_symbol
        || (trimmed.len() >= 8 && trimmed.len() % 4 == 0 && (has_upper && (has_lower || has_digit)));
    if !looks_encoded {
        return false;
    }
    let Ok(decoded) = base64_decode(trimmed) else {
        return false;
    };
    if decoded.is_empty() || decoded == trimmed {
        return false;
    }
    decoded
        .chars()
        .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
}

fn push_unique(hints: &mut Vec<ContextAction>, action: ContextAction) {
    if !hints.contains(&action) {
        hints.push(action);
    }
}

pub fn detect_context_hints(text: &str) -> Vec<ContextAction> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return vec![ContextAction::CurrentTimestamp];
    }

    let mut hints = Vec::new();

    if looks_like_jwt(trimmed) {
        push_unique(&mut hints, ContextAction::JwtDecode);
    }

    if ((trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']')))
        && parse_json_value(trimmed).is_ok()
    {
        push_unique(&mut hints, ContextAction::JsonFormat);
        push_unique(&mut hints, ContextAction::JsonMinify);
    }

    if looks_like_timestamp(trimmed) {
        push_unique(&mut hints, ContextAction::TimestampToDate);
    }

    if contains_url_percent_encoding(trimmed) {
        push_unique(&mut hints, ContextAction::UrlDecode);
    }

    if contains_unicode_escape(trimmed) {
        push_unique(&mut hints, ContextAction::UnicodeDecode);
    }

    if !looks_like_jwt(trimmed) && looks_like_base64(trimmed) {
        push_unique(&mut hints, ContextAction::Base64Decode);
    }

    if trimmed.contains('\n') {
        let lines: Vec<&str> = text.lines().collect();
        let has_empty = lines.iter().any(|l| l.trim().is_empty());
        let has_outer_ws = lines.iter().any(|l| l.trim() != *l);
        if has_empty {
            push_unique(&mut hints, ContextAction::RemoveEmptyLines);
        }
        if has_outer_ws {
            push_unique(&mut hints, ContextAction::TrimLines);
        }
        push_unique(&mut hints, ContextAction::DedupeLines);
        push_unique(&mut hints, ContextAction::SortLinesAsc);
    }

    hints
}

pub fn apply_action(action: ContextAction, text: &str) -> Result<String, String> {
    match action {
        ContextAction::JsonFormat => format_json(text).map_err(|e| e.to_string()),
        ContextAction::JsonMinify => minify_json(text).map_err(|e| e.to_string()),
        ContextAction::Base64Decode => base64_decode(text),
        ContextAction::Base64Encode => Ok(base64_encode(text)),
        ContextAction::UrlDecode => url_decode(text),
        ContextAction::UrlEncode => Ok(url_encode(text)),
        ContextAction::UnicodeDecode => unicode_decode(text),
        ContextAction::UnicodeEncode => Ok(unicode_encode(text)),
        ContextAction::TimestampToDate => timestamp_to_readable(text),
        ContextAction::CurrentTimestamp => Ok(current_timestamp_summary()),
        ContextAction::JwtDecode => decode_jwt(text),
        ContextAction::DedupeLines => Ok(dedupe_lines(text)),
        ContextAction::SortLinesAsc => Ok(sort_lines(text, true)),
        ContextAction::SortLinesDesc => Ok(sort_lines(text, false)),
        ContextAction::TrimLines => Ok(trim_lines(text)),
        ContextAction::RemoveEmptyLines => Ok(remove_empty_lines(text)),
        ContextAction::UpperCase => Ok(text.to_uppercase()),
        ContextAction::LowerCase => Ok(text.to_lowercase()),
    }
}
