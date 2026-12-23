#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

pub fn expand_template(body: &str, clipboard: &str) -> String {
    if !body.contains("{{") {
        return body.to_string();
    }
    let (date, time) = local_date_time();
    expand_template_at(body, clipboard, &date, &time)
}

pub fn expand_template_at(body: &str, clipboard: &str, date: &str, time: &str) -> String {
    let mut out = String::with_capacity(body.len());
    let mut rest = body;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after_open = &rest[start + 2..];
        if let Some(end) = after_open.find("}}") {
            let token = &after_open[..end];
            if token.contains('{') {
                out.push('{');
                rest = &rest[start + 1..];
                continue;
            }
            match token {
                "date" => out.push_str(date),
                "time" => out.push_str(time),
                "datetime" => {
                    out.push_str(date);
                    out.push(' ');
                    out.push_str(time);
                }
                "clipboard" => out.push_str(clipboard),
                _ => {
                    out.push_str("{{");
                    out.push_str(token);
                    out.push_str("}}");
                }
            }
            rest = &after_open[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            return out;
        }
    }
    out.push_str(rest);
    out
}

fn local_date_time() -> (String, String) {
    #[cfg(unix)]
    if let Some(pair) = read_unix_local_date_time() {
        return pair;
    }

    #[cfg(windows)]
    {
        return read_windows_local_date_time();
    }

    #[cfg(not(windows))]
    {
        // OS local offset unavailable; fall back to UTC derived from SystemTime.
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        format_utc_date_time(secs)
    }
}

#[cfg(unix)]
fn read_unix_local_date_time() -> Option<(String, String)> {
    let output = std::process::Command::new("date")
        .arg("+%Y-%m-%d %H:%M")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout);
    let mut parts = raw.split_whitespace();
    let date = parts.next()?;
    let time = parts.next()?;
    if is_valid_date_time(date, time) {
        Some((date.to_string(), time.to_string()))
    } else {
        None
    }
}

#[cfg(unix)]
fn is_valid_date_time(date: &str, time: &str) -> bool {
    let db = date.as_bytes();
    let tb = time.as_bytes();
    db.len() == 10
        && db[4] == b'-'
        && db[7] == b'-'
        && db.iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
        && tb.len() == 5
        && tb[2] == b':'
        && tb.iter()
            .enumerate()
            .all(|(i, b)| i == 2 || b.is_ascii_digit())
}

#[cfg(windows)]
fn read_windows_local_date_time() -> (String, String) {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
    }

    let mut st = SystemTimeWin {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    // SAFETY: GetLocalTime writes into a valid, aligned stack-allocated SYSTEMTIME struct.
    unsafe {
        GetLocalTime(&mut st);
    }
    (
        format!("{:04}-{:02}-{:02}", st.year, st.month, st.day),
        format!("{:02}:{:02}", st.hour, st.minute),
    )
}

#[cfg(any(not(windows), test))]
fn format_utc_date_time(unix_secs: u64) -> (String, String) {
    let secs = i64::try_from(unix_secs).unwrap_or(i64::MAX);
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = sec_of_day / 3_600;
    let minute = (sec_of_day % 3_600) / 60;
    (
        format!("{year:04}-{month:02}-{day:02}"),
        format!("{hour:02}:{minute:02}"),
    )
}

#[cfg(any(not(windows), test))]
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_all_placeholders_deterministically() {
        let out = expand_template_at(
            "日期={{date}} 时间={{time}} 完整={{datetime}} 剪贴板={{clipboard}}",
            "hello",
            "2026-12-22",
            "09:42",
        );
        assert_eq!(
            out,
            "日期=2026-12-22 时间=09:42 完整=2026-12-22 09:42 剪贴板=hello"
        );
    }

    #[test]
    fn empty_clipboard_replaces_with_empty_string() {
        assert_eq!(
            expand_template_at("a[{{clipboard}}]b", "", "2026-12-22", "09:42"),
            "a[]b"
        );
    }

    #[test]
    fn preserves_unknown_and_unclosed_tokens_and_avoids_double_expansion() {
        assert_eq!(
            expand_template_at(
                "{{unknown}} {{{date}}} {{clipboard}} {{time",
                "{{date}}",
                "2026-12-22",
                "09:42",
            ),
            "{{unknown}} {2026-12-22} {{date}} {{time"
        );
    }

    #[test]
    fn formats_utc_epoch_and_leap_day() {
        assert_eq!(
            format_utc_date_time(0),
            ("1970-01-01".to_string(), "00:00".to_string())
        );
        assert_eq!(
            format_utc_date_time(1_709_251_199),
            ("2024-02-29".to_string(), "23:59".to_string())
        );
        assert_eq!(
            format_utc_date_time(1_766_396_520),
            ("2025-12-22".to_string(), "09:42".to_string())
        );
    }

    #[test]
    fn expand_template_produces_valid_date_and_time_format() {
        let out = expand_template("{{date}}|{{time}}|{{datetime}}|{{clipboard}}", "clip");
        let parts: Vec<&str> = out.split('|').collect();
        assert_eq!(parts.len(), 4);
        assert_eq!(parts[0].len(), 10);
        assert_eq!(parts[1].len(), 5);
        assert_eq!(parts[2], format!("{} {}", parts[0], parts[1]));
        assert_eq!(parts[3], "clip");
        assert!(parts[0].as_bytes()[4] == b'-' && parts[0].as_bytes()[7] == b'-');
        assert!(parts[1].as_bytes()[2] == b':');
    }
}
