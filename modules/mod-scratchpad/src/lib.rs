pub mod store;
pub mod transforms;

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

use nookim_kernel::ScopedStorage;
use nookim_sdk::{
    Action, ActionOutcome, McpExposurePolicy, ModuleContext, ModuleError, ModuleManifest,
    ModuleResult, NookimModule, Payload, QueryContext, QueryHit, RowSignal, SupportedOs,
    UiSurfaceHandle, UiSurfaceSpec,
};

pub use crate::store::{DEFAULT_TABS, MAX_TABS, SCRATCHPAD_MODULE_ID, ScratchpadHandle, ScratchpadState, ScratchpadTab};
pub use crate::transforms::{
    ContextAction, JsonErrorInfo, ScratchpadStats, apply_action, base64_decode, base64_encode,
    compute_stats, current_timestamp_summary, decode_jwt, dedupe_lines, detect_context_hints,
    format_json, minify_json, remove_empty_lines, sort_lines, timestamp_to_readable, trim_lines,
    unicode_decode, unicode_encode, url_decode, url_encode,
};

pub const SCRATCHPAD_SURFACE_ID: &str = "scratchpad.main";

const TRIGGERS: &[&str] = &[
    "草稿",
    "note",
    "scratch",
    "pad",
    "json",
    "base64",
    "b64",
    "jwt",
    "url",
    "时间戳",
    "ts",
];

const MANIFEST: ModuleManifest = ModuleManifest {
    id: SCRATCHPAD_MODULE_ID,
    name: "草稿纸",
    icon: "file-text",
    triggers: TRIGGERS,
    capabilities: &[],
    required_permissions: &[],
    supported_os: SupportedOs::All,
    default_enabled: true,
    core_locked: false,
    mcp_policy: McpExposurePolicy::Disabled,
};

pub struct ScratchpadModule {
    handle: RwLock<Option<ScratchpadHandle>>,
    last_previews: Mutex<HashMap<String, String>>,
}

impl Default for ScratchpadModule {
    fn default() -> Self {
        Self::new()
    }
}

impl ScratchpadModule {
    pub fn new() -> Self {
        Self {
            handle: RwLock::new(None),
            last_previews: Mutex::new(HashMap::new()),
        }
    }

    pub fn with_handle(handle: ScratchpadHandle) -> Self {
        Self {
            handle: RwLock::new(Some(handle)),
            last_previews: Mutex::new(HashMap::new()),
        }
    }

    pub fn handle(&self) -> Option<ScratchpadHandle> {
        self.handle.read().ok().and_then(|g| g.clone())
    }

    fn build_surface(&self) -> UiSurfaceHandle {
        let state = self
            .handle()
            .map(|h| h.state())
            .unwrap_or_default();
        let tabs = state
            .tabs
            .into_iter()
            .map(|t| (t.title, t.content))
            .collect();
        UiSurfaceHandle::new(
            SCRATCHPAD_MODULE_ID,
            SCRATCHPAD_SURFACE_ID,
            UiSurfaceSpec::MultiTabEditor {
                tabs,
                active: state.active_index,
            },
        )
    }

    fn open_hit(&self, score: u32) -> QueryHit {
        let tab_count = self
            .handle()
            .map(|h| h.state().tabs.len())
            .unwrap_or(DEFAULT_TABS);
        QueryHit {
            module_id: SCRATCHPAD_MODULE_ID.into(),
            id: SCRATCHPAD_SURFACE_ID.into(),
            icon: "file-text".into(),
            icon_image: None,
            title: "草稿纸".into(),
            meta: Some(format!("{tab_count} 个本地标签页 · 文本转换与格式化")),
            inline_answer: None,
            score,
            signal: RowSignal::None,
            primary_action: Action {
                id: "open".into(),
                label: "打开草稿纸".into(),
                icon: "file-text".into(),
                shortcut: Some("↵".into()),
                requires_confirmation: false,
            },
            secondary_actions: Vec::new(),
        }
    }

    fn preview_hit(
        &self,
        id: &str,
        title: String,
        meta: String,
        output: String,
        signal: RowSignal,
        score: u32,
    ) -> QueryHit {
        if let Ok(mut map) = self.last_previews.lock() {
            map.insert(id.to_string(), output.clone());
        }
        let inline = single_line_preview(&output, 96);
        QueryHit {
            module_id: SCRATCHPAD_MODULE_ID.into(),
            id: id.into(),
            icon: "sparkles".into(),
            icon_image: None,
            title,
            meta: Some(meta),
            inline_answer: Some(inline),
            score,
            signal,
            primary_action: Action {
                id: format!("copy:{id}"),
                label: "复制结果".into(),
                icon: "copy".into(),
                shortcut: Some("↵".into()),
                requires_confirmation: false,
            },
            secondary_actions: vec![Action {
                id: format!("paste:{id}"),
                label: "回贴结果".into(),
                icon: "clipboard".into(),
                shortcut: Some("Ctrl+↵".into()),
                requires_confirmation: false,
            }],
        }
    }

    fn resolve_output(&self, key: &str, payload: Payload) -> Option<String> {
        match payload {
            Payload::Text(text) if !text.is_empty() => Some(text),
            _ => self
                .last_previews
                .lock()
                .ok()
                .and_then(|map| map.get(key).cloned()),
        }
    }
}

fn single_line_preview(text: &str, max_chars: usize) -> String {
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn split_prefix<'a>(raw: &'a str, prefixes: &[&str]) -> Option<&'a str> {
    let trimmed = raw.trim();
    for &p in prefixes {
        if let Some(head) = trimmed.get(..p.len())
            && head.eq_ignore_ascii_case(p)
        {
            let rest = &trimmed[p.len()..];
            if rest.is_empty() {
                return Some("");
            }
            if let Some(arg) = rest.strip_prefix(|c: char| c.is_whitespace()) {
                return Some(arg.trim());
            }
        }
    }
    None
}

fn matches_trigger(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    TRIGGERS.iter().any(|t| {
        let tl = t.to_ascii_lowercase();
        lower == tl || lower.starts_with(&format!("{tl} ")) || tl.starts_with(&lower) && lower.len() >= 2
    })
}

impl NookimModule for ScratchpadModule {
    fn manifest(&self) -> &ModuleManifest {
        &MANIFEST
    }

    fn on_enable(&self, ctx: &ModuleContext) -> ModuleResult<()> {
        let Ok(mut guard) = self.handle.write() else {
            return Err(ModuleError::Fault("scratchpad handle lock poisoned".into()));
        };
        if guard.is_none() {
            let db_path = ctx.data_dir.join("scratchpad.sqlite");
            let storage = ScopedStorage::open_file(&db_path)
                .map_err(|err| ModuleError::Execution(format!("无法打开草稿纸数据库：{err}")))?;
            *guard = Some(ScratchpadHandle::new(Arc::new(storage)));
        }
        Ok(())
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let trimmed = input.raw_input.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        let mut hits = Vec::new();

        if let Some(arg) = split_prefix(trimmed, &["json"])
            && !arg.is_empty()
        {
            match format_json(arg) {
                Ok(pretty) => {
                    hits.push(self.preview_hit(
                        "preview.json.format",
                        "格式化 JSON".into(),
                        "2 空格缩进预览".into(),
                        pretty,
                        RowSignal::Ok,
                        950,
                    ));
                    if let Ok(min) = minify_json(arg) {
                        hits.push(self.preview_hit(
                            "preview.json.minify",
                            "压缩 JSON".into(),
                            "单行紧凑预览".into(),
                            min,
                            RowSignal::Ok,
                            920,
                        ));
                    }
                }
                Err(err) => {
                    hits.push(QueryHit {
                        module_id: SCRATCHPAD_MODULE_ID.into(),
                        id: "preview.json.error".into(),
                        icon: "file-text".into(),
                        icon_image: None,
                        title: format!("JSON 错误：第 {} 行第 {} 列", err.line, err.column),
                        meta: Some(err.message),
                        inline_answer: None,
                        score: 940,
                        signal: RowSignal::Err,
                        primary_action: Action {
                            id: "open".into(),
                            label: "在草稿纸中修复".into(),
                            icon: "file-text".into(),
                            shortcut: Some("↵".into()),
                            requires_confirmation: false,
                        },
                        secondary_actions: Vec::new(),
                    });
                }
            }
        } else if let Some(arg) = split_prefix(trimmed, &["b64", "base64"])
            && !arg.is_empty()
        {
            if let Ok(decoded) = base64_decode(arg)
                && !decoded.is_empty()
                && decoded
                    .chars()
                    .all(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
            {
                hits.push(self.preview_hit(
                    "preview.b64.decode",
                    "Base64 解码".into(),
                    "快速解码预览".into(),
                    decoded,
                    RowSignal::Ok,
                    950,
                ));
            }
            hits.push(self.preview_hit(
                "preview.b64.encode",
                "Base64 编码".into(),
                "快速编码预览".into(),
                base64_encode(arg),
                RowSignal::Ok,
                910,
            ));
        } else if let Some(arg) = split_prefix(trimmed, &["ts", "时间戳"]) {
            if arg.is_empty() {
                hits.push(self.preview_hit(
                    "preview.ts.now",
                    "当前时间戳".into(),
                    "秒 / 毫秒 / ISO UTC".into(),
                    current_timestamp_summary(),
                    RowSignal::Ok,
                    930,
                ));
            } else if let Ok(readable) = timestamp_to_readable(arg) {
                hits.push(self.preview_hit(
                    "preview.ts.convert",
                    "时间戳转日期".into(),
                    "UTC 与北京时间".into(),
                    readable,
                    RowSignal::Ok,
                    950,
                ));
            }
        } else if let Some(arg) = split_prefix(trimmed, &["jwt"])
            && !arg.is_empty()
        {
            if let Ok(decoded) = decode_jwt(arg) {
                hits.push(self.preview_hit(
                    "preview.jwt.decode",
                    "JWT 解析结果".into(),
                    "只读解析（未验签）".into(),
                    decoded,
                    RowSignal::Ok,
                    950,
                ));
            }
        } else if let Some(arg) = split_prefix(trimmed, &["url"])
            && !arg.is_empty()
        {
            if transforms::contains_url_percent_encoding(arg)
                && let Ok(decoded) = url_decode(arg)
            {
                hits.push(self.preview_hit(
                    "preview.url.decode",
                    "URL 解码".into(),
                    "快速解码预览".into(),
                    decoded,
                    RowSignal::Ok,
                    940,
                ));
            }
            hits.push(self.preview_hit(
                "preview.url.encode",
                "URL 编码".into(),
                "RFC 3986 编码预览".into(),
                url_encode(arg),
                RowSignal::Ok,
                900,
            ));
        }

        if matches_trigger(trimmed) || !hits.is_empty() {
            hits.push(self.open_hit(if hits.is_empty() { 900 } else { 700 }));
        }

        hits
    }

    fn open_surface(
        &self,
        entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        if entry_id == SCRATCHPAD_SURFACE_ID || entry_id.is_empty() {
            Ok(self.build_surface())
        } else {
            Err(ModuleError::Execution(format!("不支持的视图入口：{entry_id}")))
        }
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if action_id == "open" {
            return Ok(ActionOutcome::OpenSurface(self.build_surface()));
        }
        if let Some(key) = action_id.strip_prefix("copy:") {
            return match self.resolve_output(key, payload) {
                Some(text) => Ok(ActionOutcome::CopyToClipboard(text)),
                None => Ok(ActionOutcome::StatusHint("没有可复制的结果".into())),
            };
        }
        if let Some(key) = action_id.strip_prefix("paste:") {
            return match self.resolve_output(key, payload) {
                Some(text) => Ok(ActionOutcome::AutoPaste(text)),
                None => Ok(ActionOutcome::StatusHint("没有可回贴的结果".into())),
            };
        }
        if action_id == "copy" {
            return match payload {
                Payload::Text(text) => Ok(ActionOutcome::CopyToClipboard(text)),
                _ => Ok(ActionOutcome::Done),
            };
        }
        if action_id == "paste" {
            return match payload {
                Payload::Text(text) => Ok(ActionOutcome::AutoPaste(text)),
                _ => Ok(ActionOutcome::Done),
            };
        }
        Ok(ActionOutcome::Done)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use nookim_sdk::{PermissionReport, TargetPrivilege};

    use super::*;

    fn test_ctx() -> ModuleContext {
        ModuleContext {
            module_id: SCRATCHPAD_MODULE_ID.into(),
            data_dir: PathBuf::from("/tmp/nookim-scratchpad-test"),
            permissions: PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        }
    }

    #[test]
    fn stats_counts_cjk_and_latin_words_accurately() {
        let stats = compute_stats("你好 world 123\n第二行!");
        assert_eq!(stats.words, 7);
        assert_eq!(stats.lines, 2);
        assert_eq!(stats.chars, "你好 world 123\n第二行!".chars().count());
        assert_eq!(stats.bytes, "你好 world 123\n第二行!".len());
        assert_eq!(
            stats.chars_no_space,
            "你好 world 123\n第二行!"
                .chars()
                .filter(|c| !c.is_whitespace())
                .count()
        );
        assert_eq!(compute_stats(""), ScratchpadStats::default());
    }

    #[test]
    fn json_format_minify_and_error_location() {
        let pretty = format_json(r#"{"a":1,"b":[2,3]}"#).unwrap();
        assert_eq!(pretty, "{\n  \"a\": 1,\n  \"b\": [\n    2,\n    3\n  ]\n}");
        let min = minify_json(&pretty).unwrap();
        assert_eq!(min, r#"{"a":1,"b":[2,3]}"#);

        let err = format_json("{\n  \"a\": 1,\n  \"b\": ,\n}").unwrap_err();
        assert_eq!(err.line, 3);
        assert!(err.column >= 8);
        assert!(format_json("   ").is_err());
    }

    #[test]
    fn base64_standard_url_safe_and_paddingless() {
        let src = "你好 Nookim?a=1&b=2";
        let enc = base64_encode(src);
        assert_eq!(base64_decode(&enc).unwrap(), src);

        let url_safe_no_pad = enc.replace('+', "-").replace('/', "_").trim_end_matches('=').to_string();
        assert_eq!(base64_decode(&url_safe_no_pad).unwrap(), src);

        let with_ws = format!("  {}\n  ", &enc);
        assert_eq!(base64_decode(&with_ws).unwrap(), src);

        assert!(base64_decode("a").is_err());
        assert!(base64_decode("ab$d").is_err());
        assert!(base64_decode("ab=c").is_err());
    }

    #[test]
    fn url_encode_and_decode_roundtrip() {
        let src = "https://nookim.dev/搜 索?a=1+2&b=hello~world";
        let enc = url_encode(src);
        assert!(enc.contains("%2B"));
        assert!(enc.contains("%20"));
        assert!(enc.contains('~'));
        assert_eq!(url_decode(&enc).unwrap(), src);
        assert_eq!(url_decode("hello+world").unwrap(), "hello world");
        assert!(url_decode("%E").is_err());
        assert!(url_decode("%ZZ").is_err());
    }

    #[test]
    fn unicode_encode_decode_with_surrogate_pairs() {
        let src = "Hi 你好 🚀";
        let enc = unicode_encode(src);
        assert_eq!(enc, "Hi \\u4f60\\u597d \\ud83d\\ude80");
        assert_eq!(unicode_decode(&enc).unwrap(), src);
        assert_eq!(unicode_decode("A\\uD83D\\uDE00B").unwrap(), "A😀B");
        assert!(unicode_decode("\\uD83D").is_err());
        assert!(unicode_decode("\\uDE00").is_err());
        assert!(unicode_decode("\\u12G4").is_err());
    }

    #[test]
    fn timestamp_conversion_and_current_summary() {
        let sec = timestamp_to_readable("1700000000").unwrap();
        assert!(sec.contains("2023-11-14 22:13:20Z"));
        assert!(sec.contains("2023-11-15 06:13:20 +08:00"));
        assert!(sec.contains("相对时间:"));

        let ms = timestamp_to_readable("1700000000123").unwrap();
        assert!(ms.contains("2023-11-14 22:13:20.123Z"));
        assert!(ms.contains("毫秒"));

        let pre_epoch = timestamp_to_readable("-86400").unwrap();
        assert!(pre_epoch.contains("1969-12-31 00:00:00Z"));

        assert!(timestamp_to_readable("not-a-ts").is_err());
        assert!(timestamp_to_readable("123456789012").is_err());

        let summary = current_timestamp_summary();
        assert!(summary.contains("秒:"));
        assert!(summary.contains("毫秒:"));
        assert!(summary.contains("ISO UTC:"));
    }

    fn make_jwt(header_json: &str, payload_json: &str) -> String {
        let b64url = |s: &str| {
            base64_encode(s)
                .replace('+', "-")
                .replace('/', "_")
                .trim_end_matches('=')
                .to_string()
        };
        format!("{}.{}.sig", b64url(header_json), b64url(payload_json))
    }

    #[test]
    fn jwt_decode_reports_expired_and_valid_states() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let expired_tok = make_jwt(
            r#"{"alg":"HS256","typ":"JWT"}"#,
            &format!(r#"{{"sub":"u1","exp":{}}}"#, now - 3600),
        );
        let expired_out = decode_jwt(&format!("Bearer {expired_tok}")).unwrap();
        assert!(expired_out.contains("已过期"));
        assert!(expired_out.contains("未校验签名"));
        assert!(expired_out.contains("\"sub\": \"u1\""));

        let valid_tok = make_jwt(
            r#"{"alg":"RS256","typ":"JWT"}"#,
            &format!(r#"{{"sub":"u2","exp":{}}}"#, now + 3600),
        );
        let valid_out = decode_jwt(&valid_tok).unwrap();
        assert!(valid_out.contains("有效"));

        assert!(decode_jwt("only.two").is_err());
    }

    #[test]
    fn line_transforms_and_apply_action() {
        assert_eq!(dedupe_lines("b\na\nb\nc\na"), "b\na\nc");
        assert_eq!(sort_lines("b\na\nc", true), "a\nb\nc");
        assert_eq!(sort_lines("b\na\nc", false), "c\nb\na");
        assert_eq!(trim_lines("  a  \n\tb\n c "), "a\nb\nc");
        assert_eq!(remove_empty_lines("a\n\n  \nb"), "a\nb");

        assert_eq!(
            apply_action(ContextAction::UpperCase, "hello").unwrap(),
            "HELLO"
        );
        assert_eq!(
            apply_action(ContextAction::LowerCase, "HELLO").unwrap(),
            "hello"
        );
        for action in [
            ContextAction::JsonFormat,
            ContextAction::JsonMinify,
            ContextAction::Base64Decode,
            ContextAction::Base64Encode,
            ContextAction::UrlDecode,
            ContextAction::UrlEncode,
            ContextAction::UnicodeDecode,
            ContextAction::UnicodeEncode,
            ContextAction::TimestampToDate,
            ContextAction::CurrentTimestamp,
            ContextAction::JwtDecode,
            ContextAction::DedupeLines,
            ContextAction::SortLinesAsc,
            ContextAction::SortLinesDesc,
            ContextAction::TrimLines,
            ContextAction::RemoveEmptyLines,
            ContextAction::UpperCase,
            ContextAction::LowerCase,
        ] {
            assert!(!action.id().is_empty());
            assert!(!action.label().is_empty());
        }
    }

    #[test]
    fn context_hint_detection_covers_all_formats() {
        assert_eq!(detect_context_hints(""), vec![ContextAction::CurrentTimestamp]);
        let json_hints = detect_context_hints(r#"{"k":1}"#);
        assert!(json_hints.contains(&ContextAction::JsonFormat));
        assert!(json_hints.contains(&ContextAction::JsonMinify));

        let jwt = make_jwt(r#"{"alg":"HS256"}"#, r#"{"sub":"1"}"#);
        assert_eq!(detect_context_hints(&jwt), vec![ContextAction::JwtDecode]);

        assert_eq!(
            detect_context_hints("1700000000"),
            vec![ContextAction::TimestampToDate]
        );
        assert!(detect_context_hints(&base64_encode("hello nookim")).contains(&ContextAction::Base64Decode));
        assert!(detect_context_hints("hello%20world").contains(&ContextAction::UrlDecode));
        assert!(detect_context_hints("\\u4f60\\u597d").contains(&ContextAction::UnicodeDecode));

        let multiline = detect_context_hints(" a \n\nb\na");
        assert!(multiline.contains(&ContextAction::RemoveEmptyLines));
        assert!(multiline.contains(&ContextAction::TrimLines));
        assert!(multiline.contains(&ContextAction::DedupeLines));
        assert!(multiline.contains(&ContextAction::SortLinesAsc));
    }

    #[test]
    fn scratchpad_handle_persists_tabs_and_enforces_bounds() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = ScratchpadHandle::new(storage.clone());

        let initial = handle.state();
        assert_eq!(initial.tabs.len(), DEFAULT_TABS);
        assert_eq!(initial.tabs[0].title, "草稿 1");
        assert_eq!(initial.tabs[1].title, "草稿 2");
        assert_eq!(initial.tabs[2].title, "草稿 3");
        assert_eq!(initial.active_index, 0);

        assert!(handle.update_content(0, "第一段内容"));
        assert!(handle.rename_tab(1, "临时 JSON"));
        assert!(!handle.rename_tab(1, "   "));
        assert!(handle.set_active_index(1));
        assert!(handle.update_content(1, "{}"));
        assert_eq!(handle.active_content(), "{}");
        assert!(!handle.set_active_index(99));

        assert!(handle.add_tab().is_some());
        assert!(handle.add_tab().is_some());
        assert_eq!(handle.state().tabs.len(), MAX_TABS);
        assert!(handle.add_tab().is_none());

        let reloaded = ScratchpadHandle::new(storage);
        let st = reloaded.state();
        assert_eq!(st.tabs.len(), MAX_TABS);
        assert_eq!(st.tabs[0].content, "第一段内容");
        assert_eq!(st.tabs[1].title, "临时 JSON");
        assert_eq!(st.tabs[1].content, "{}");
        assert_eq!(st.active_index, 4);

        while reloaded.state().tabs.len() > 1 {
            assert!(reloaded.remove_tab(0));
        }
        assert!(!reloaded.remove_tab(0));
        assert_eq!(reloaded.state().tabs.len(), 1);
    }

    #[test]
    fn module_queries_and_executes_open_and_inline_previews() {
        let handle = ScratchpadHandle::open_in_memory().unwrap();
        let module = ScratchpadModule::with_handle(handle);
        let ctx = test_ctx();

        assert_eq!(module.manifest().id, "builtin.scratchpad");
        assert_eq!(module.manifest().name, "草稿纸");
        assert!(module.manifest().default_enabled);
        assert!(!module.manifest().core_locked);
        assert_eq!(module.manifest().supported_os, SupportedOs::All);

        let open_hits = module.query(&QueryContext {
            raw_input: "草稿".into(),
            clipboard: None,
        });
        assert_eq!(open_hits.len(), 1);
        assert_eq!(open_hits[0].id, SCRATCHPAD_SURFACE_ID);
        assert!(matches!(
            module.execute("open", Payload::Empty, &ctx).unwrap(),
            ActionOutcome::OpenSurface(UiSurfaceHandle {
                spec: UiSurfaceSpec::MultiTabEditor { .. },
                ..
            })
        ));

        let json_hits = module.query(&QueryContext {
            raw_input: r#"json {"a":1}"#.into(),
            clipboard: None,
        });
        assert!(json_hits.iter().any(|h| h.id == "preview.json.format"));
        match module
            .execute("copy:preview.json.format", Payload::Empty, &ctx)
            .unwrap()
        {
            ActionOutcome::CopyToClipboard(val) => assert!(val.contains("{\n  \"a\": 1\n}")),
            other => panic!("unexpected outcome: {other:?}"),
        }

        let b64 = base64_encode("nookim");
        let b64_hits = module.query(&QueryContext {
            raw_input: format!("b64 {b64}"),
            clipboard: None,
        });
        assert!(b64_hits.iter().any(|h| h.id == "preview.b64.decode"));
        match module
            .execute("paste:preview.b64.decode", Payload::Empty, &ctx)
            .unwrap()
        {
            ActionOutcome::AutoPaste(val) => assert_eq!(val, "nookim"),
            other => panic!("unexpected outcome: {other:?}"),
        }

        let ts_hits = module.query(&QueryContext {
            raw_input: "ts 1700000000".into(),
            clipboard: None,
        });
        assert!(ts_hits.iter().any(|h| h.id == "preview.ts.convert"));

        let jwt = make_jwt(r#"{"alg":"HS256"}"#, r#"{"sub":"abc"}"#);
        let jwt_hits = module.query(&QueryContext {
            raw_input: format!("jwt {jwt}"),
            clipboard: None,
        });
        assert!(jwt_hits.iter().any(|h| h.id == "preview.jwt.decode"));

        let url_hits = module.query(&QueryContext {
            raw_input: "url hello%20world".into(),
            clipboard: None,
        });
        assert!(url_hits.iter().any(|h| h.id == "preview.url.decode"));
    }
}
