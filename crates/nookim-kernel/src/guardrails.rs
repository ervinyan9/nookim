use nookim_sdk::ClipboardSample;

pub const MAX_CLIPBOARD_SAMPLE_BYTES: usize = 64 * 1024;

/// 剪贴板热路径截断护栏：严禁把几十 MB 原文直接送入嗅探与路由链路。
pub fn build_clipboard_sample(raw: &str, mime: impl Into<String>) -> ClipboardSample {
    let total_bytes = raw.len();
    let (head_text, truncated) = if total_bytes > MAX_CLIPBOARD_SAMPLE_BYTES {
        let mut cut = MAX_CLIPBOARD_SAMPLE_BYTES;
        while !raw.is_char_boundary(cut) {
            cut -= 1;
        }
        (raw[..cut].to_string(), true)
    } else {
        (raw.to_string(), false)
    };

    let contains_secret = looks_like_secret(&head_text);
    ClipboardSample {
        head_text,
        total_bytes,
        truncated,
        contains_secret,
        mime: mime.into(),
    }
}

/// 高熵凭据/密钥本地嗅探护栏：命中后强制熔断向外部云端翻译与大模型 API 的自动秒荐。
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
