pub mod directory;
pub mod gemini;
pub mod refs;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use nookim_kernel::{LexiconPreset, ScopedStorage, fuzzy_match_score};
use nookim_platform::{delete_secret, load_secret, save_secret};
use nookim_sdk::{
    Action, ActionOutcome, ListRow, MasterDetailData, McpExposurePolicy, ModuleContext,
    ModuleError, ModuleManifest, ModuleResult, NookimModule, Payload, PreviewContent,
    QueryContext, QueryHit, RowSignal, SupportedOs, UiSurfaceHandle, UiSurfaceSpec,
};
use serde::{Deserialize, Serialize};

pub use directory::{
    LEXICON_DIRECTORY, category_names, default_path_for_domain, domain_names, format_path,
    infer_path_from_legacy_domain, normalize_path, subcategory_names,
};
pub use gemini::{
    GeminiAskRequest, LEXICON_GUIDE_LINES, ask_with_gemini, build_chat_completions_request_body,
    build_system_instruction, build_user_prompt_text, curated_gemini_models,
    curated_models_for_provider, effective_provider_catalog, effective_provider_default_model,
    effective_provider_enabled_models, extract_chat_completion_text, fetch_provider_models,
    is_supported_chat_model_id, is_supported_model_for_provider, lexicon_response_schema_json,
    parse_models_list_json, parse_models_list_json_for_provider, parse_turn_result_json,
    resolve_chat_completions_url, resolve_models_url, should_retry_without_response_format,
};
pub use refs::{
    LexiconRef, MentionToken, REF_LIST_MAX_HEIGHT, REF_ROW_HEIGHT, REF_SCROLLBAR_ACTIVE_WIDTH,
    REF_SCROLLBAR_HIT_WIDTH, REF_SCROLLBAR_IDLE_WIDTH, REF_SCROLLBAR_MIN_THUMB, RefCandidate,
    RefFilterOutput, RefItemKind, RefScope, ScrollbarMetrics, apply_mention_removal,
    build_pinyin_tokens, compute_scrollbar_metrics, detect_mention, filter_refs,
    is_ref_row_visible, is_supported_image_path, scroll_top_for_nearest, scroll_top_from_thumb_y,
    step_ref_cursor, text_matches_query,
};

pub const MODULE_ID: &str = "builtin.lexicon";
pub const SURFACE_ID_MAIN: &str = "lexicon.main";
pub const ACTION_ID_OPEN: &str = "lexicon.open";
pub const ACTION_ID_LOOKUP: &str = "lexicon.lookup";
pub const ACTION_ID_OPEN_CARD: &str = "lexicon.open_card";
pub const ACTION_ID_PASTE: &str = "lexicon.paste";
pub const ACTION_ID_COPY_EN: &str = "lexicon.copy_en";
pub const ACTION_ID_COPY_MD: &str = "lexicon.copy_md";
pub const SECRET_ACCOUNT_GEMINI_KEY: &str = "lexicon.gemini_api_key";

const STORAGE_KEY_ARCHIVE_V2: &str = "archive_v2";
const STORAGE_KEY_THREADS_V2: &str = "threads_v2";
const STORAGE_KEY_LEGACY_CARDS_V1: &str = "cards_v1";
const MAX_STORED_THREADS: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisualEffect {
    Offset,
    Shadow,
    Optical,
    Seal,
}

impl VisualEffect {
    pub fn control_spec(self) -> (&'static str, f32, f32, f32, f32, &'static str) {
        match self {
            Self::Offset => ("偏移距离", 0.0, 10.0, 1.0, 5.0, "px"),
            Self::Shadow => ("模糊半径", 0.0, 10.0, 1.0, 4.0, "px"),
            Self::Optical => ("眼睛大小", 60.0, 140.0, 5.0, 110.0, "%"),
            Self::Seal => ("白边宽度", 0.0, 8.0, 1.0, 4.0, "px"),
        }
    }

    pub fn default_tune(self) -> f32 {
        self.control_spec().4
    }

    pub fn clamp_tune(self, value: f32) -> f32 {
        let (_, min, max, step, _, _) = self.control_spec();
        let clamped = value.clamp(min, max);
        if step > 0.0 {
            ((clamped - min) / step).round() * step + min
        } else {
            clamped
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LedgerPart {
    pub label: String,
    pub value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum LexiconAnchor {
    Ledger {
        example: bool,
        unit: String,
        total: f64,
        parts: Vec<LedgerPart>,
    },
    Sequence {
        steps: Vec<String>,
    },
    Visual {
        effect: VisualEffect,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LensPoint {
    pub label: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextTermSuggestion {
    pub relation: String,
    pub term: String,
    pub question: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClarifyChoice {
    pub label: String,
    pub question: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LexiconAnswer {
    pub term_zh: String,
    #[serde(default)]
    pub term_en: String,
    pub one_liner: String,
    #[serde(default)]
    pub ambiguity_note: Option<String>,
    pub anchor: LexiconAnchor,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub ai_prompt: String,
    #[serde(default)]
    pub lens: Vec<LensPoint>,
    #[serde(default)]
    pub confusable: String,
    #[serde(default)]
    pub next_terms: Vec<NextTermSuggestion>,
    pub path: [String; 3],
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_terms: Vec<LexiconAnswer>,
}

impl LexiconAnswer {
    pub fn standalone(&self) -> Self {
        let mut answer = self.clone();
        answer.related_terms.clear();
        answer
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum LexiconTurnResult {
    Answer(LexiconAnswer),
    Clarify {
        question: String,
        #[serde(default)]
        choices: Vec<ClarifyChoice>,
    },
}

impl LexiconTurnResult {
    pub fn as_answer(&self) -> Option<&LexiconAnswer> {
        match self {
            Self::Answer(a) => Some(a),
            Self::Clarify { .. } => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LexiconTurn {
    pub id: String,
    pub q: String,
    pub model: String,
    #[serde(default)]
    pub refs: Vec<LexiconRef>,
    #[serde(default)]
    pub result: Option<LexiconTurnResult>,
    #[serde(default)]
    pub tune: Option<f32>,
    #[serde(default)]
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LexiconThread {
    pub id: String,
    pub turns: Vec<LexiconTurn>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkedTurnRecord {
    pub thread_id: String,
    pub turn_id: String,
    pub turn: LexiconTurn,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchivedTerm {
    pub id: String,
    pub term_zh: String,
    #[serde(default)]
    pub term_en: String,
    pub path: [String; 3],
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub note: String,
    #[serde(default)]
    pub linked_turns: Vec<LinkedTurnRecord>,
    pub latest_answer: LexiconAnswer,
    #[serde(default)]
    pub latest_model: String,
    #[serde(default)]
    pub tune: Option<f32>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

impl ArchivedTerm {
    pub fn paste_text(&self) -> String {
        if self.term_en.trim().is_empty() {
            self.term_zh.clone()
        } else {
            format!("{}（{}）", self.term_zh, self.term_en.trim())
        }
    }

    pub fn to_markdown(&self) -> String {
        let mut lines = Vec::new();
        let path_str = format_path(&self.path);
        if self.term_en.trim().is_empty() {
            lines.push(format!("### {} `[{}]`", self.term_zh, path_str));
        } else {
            lines.push(format!(
                "### {} · {} `[{}]`",
                self.term_zh, self.term_en, path_str
            ));
        }
        lines.push(format!("- **本质**：{}", self.latest_answer.one_liner));
        if let Some(amb) = &self.latest_answer.ambiguity_note
            && !amb.trim().is_empty()
        {
            lines.push(format!("- **口径分叉**：{}", amb.trim()));
        }
        match &self.latest_answer.anchor {
            LexiconAnchor::Ledger {
                example,
                unit,
                total,
                parts,
            } => {
                let prefix = if *example { "示例 · " } else { "" };
                let parts_str: Vec<String> = parts
                    .iter()
                    .map(|p| format!("{} {} {}", p.label, format_number(p.value), unit))
                    .collect();
                lines.push(format!(
                    "- **{}合计 {} {}**：{}",
                    prefix,
                    format_number(*total),
                    unit,
                    parts_str.join(" + ")
                ));
            }
            LexiconAnchor::Sequence { steps } => {
                lines.push(format!("- **流程**：{}", steps.join(" → ")));
            }
            LexiconAnchor::Visual { effect } => {
                let label = match effect {
                    VisualEffect::Offset => "套色偏移图解",
                    VisualEffect::Shadow => "投影图解",
                    VisualEffect::Optical => "光学校正图解",
                    VisualEffect::Seal => "模切贴纸图解",
                };
                lines.push(format!("- **图解**：{label}"));
            }
        }
        if !self.latest_answer.ai_prompt.trim().is_empty() {
            lines.push(format!(
                "- **对 AI 说**：{}",
                self.latest_answer.ai_prompt.trim()
            ));
        }
        for slot in &self.latest_answer.lens {
            lines.push(format!("- **{}**：{}", slot.label, slot.text));
        }
        if !self.latest_answer.confusable.trim().is_empty() {
            lines.push(format!("- **易混辨析**：{}", self.latest_answer.confusable));
        }
        if !self.tags.is_empty() {
            lines.push(format!("- **标签**：{}", self.tags.join("、")));
        }
        if !self.projects.is_empty() {
            lines.push(format!("- **关联项目**：{}", self.projects.join("、")));
        }
        if !self.note.trim().is_empty() {
            lines.push(format!("- **备注**：{}", self.note.trim()));
        }
        lines.join("\n")
    }
}

pub fn format_number(v: f64) -> String {
    if (v.fract()).abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// 兼容旧版 v1 数据结构，仅用于平滑迁移已有用户本地词库与导入旧备份。
#[derive(Debug, Clone, Deserialize)]
struct LegacyLensSlotV1 {
    label: String,
    content: String,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyRelatedTermV1 {
    relation: String,
    term: String,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyCardV1 {
    #[serde(default)]
    id: String,
    term_zh: String,
    #[serde(default)]
    term_en: String,
    #[serde(default)]
    domain: String,
    one_liner: String,
    #[serde(default)]
    ambiguity_note: Option<String>,
    #[serde(default)]
    anchor_text: String,
    #[serde(default)]
    lens_slots: Vec<LegacyLensSlotV1>,
    #[serde(default)]
    confusable: String,
    #[serde(default)]
    next_terms: Vec<LegacyRelatedTermV1>,
    #[serde(default)]
    query_anchors: Vec<String>,
    #[serde(default)]
    user_note: Option<String>,
    #[serde(default)]
    preset_name: String,
    #[serde(default)]
    updated_at_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyExportBundleV1 {
    cards: Vec<LegacyCardV1>,
}

fn convert_legacy_v1_card(card: LegacyCardV1) -> ArchivedTerm {
    let path = infer_path_from_legacy_domain(&card.domain);
    let ts = if card.updated_at_ms > 0 {
        card.updated_at_ms
    } else {
        now_epoch_ms()
    };
    let steps = if card.anchor_text.trim().is_empty() {
        vec!["识别场景".into(), "定位术语".into(), "核对边界".into()]
    } else {
        let chunks: Vec<String> = card
            .anchor_text
            .split(['；', '。', '，', ';', '→'])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .take(3)
            .collect();
        if chunks.len() == 3 {
            chunks
        } else {
            vec![
                card.term_zh.clone(),
                card.anchor_text.chars().take(15).collect(),
                "核对边界".into(),
            ]
        }
    };

    let answer = LexiconAnswer {
        term_zh: card.term_zh.clone(),
        term_en: card.term_en.clone(),
        one_liner: card.one_liner.clone(),
        ambiguity_note: card.ambiguity_note.clone(),
        anchor: LexiconAnchor::Sequence { steps },
        ai_prompt: String::new(),
        lens: card
            .lens_slots
            .into_iter()
            .take(2)
            .map(|s| LensPoint {
                label: s.label,
                text: s.content,
            })
            .collect(),
        confusable: card.confusable.clone(),
        next_terms: card
            .next_terms
            .into_iter()
            .take(3)
            .map(|r| NextTermSuggestion {
                relation: r.relation,
                question: format!("{}和{}有什么区别？", r.term, card.term_zh),
                term: r.term,
            })
            .collect(),
        path: path.clone(),
        tags: Vec::new(),
        projects: Vec::new(),
        related_terms: Vec::new(),
    };

    let id = if card.id.trim().is_empty() {
        format!("lex.{ts}")
    } else {
        card.id
    };

    let linked_turns: Vec<LinkedTurnRecord> = card
        .query_anchors
        .into_iter()
        .enumerate()
        .filter(|(_, q)| !q.trim().is_empty())
        .map(|(i, q)| {
            let turn_id = format!("legacy.{id}.{i}");
            LinkedTurnRecord {
                thread_id: format!("legacy.thread.{id}"),
                turn_id: turn_id.clone(),
                turn: LexiconTurn {
                    id: turn_id,
                    q,
                    model: if card.preset_name.trim().is_empty() {
                        "已迁移".into()
                    } else {
                        card.preset_name.clone()
                    },
                    refs: Vec::new(),
                    result: Some(LexiconTurnResult::Answer(answer.clone())),
                    tune: None,
                    created_at_ms: ts,
                },
            }
        })
        .collect();

    ArchivedTerm {
        id,
        term_zh: card.term_zh,
        term_en: card.term_en,
        path,
        tags: Vec::new(),
        projects: Vec::new(),
        note: card.user_note.unwrap_or_default(),
        linked_turns,
        latest_answer: answer,
        latest_model: if card.preset_name.trim().is_empty() {
            "已迁移".into()
        } else {
            card.preset_name
        },
        tune: None,
        updated_at_ms: ts,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LexiconExportBundleV2 {
    pub schema_version: u32,
    pub archived: Vec<ArchivedTerm>,
    #[serde(default)]
    pub threads: Vec<LexiconThread>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LexiconProvider {
    #[default]
    Gemini,
    DeepSeek,
    Custom,
}

impl LexiconProvider {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "deepseek" => Self::DeepSeek,
            "custom" => Self::Custom,
            _ => Self::Gemini,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::DeepSeek => "deepseek",
            Self::Custom => "custom",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Gemini => "Gemini",
            Self::DeepSeek => "DeepSeek",
            Self::Custom => "自定义",
        }
    }

    pub fn default_base_url(self) -> &'static str {
        match self {
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai",
            Self::DeepSeek => "https://api.deepseek.com/v1",
            Self::Custom => "",
        }
    }

    pub fn default_model(self) -> &'static str {
        match self {
            Self::Gemini => "gemini-4-hydrogen",
            Self::DeepSeek => "deepseek-chat",
            Self::Custom => "",
        }
    }

    pub fn builtin_catalog_models(&self) -> &'static [&'static str] {
        match self {
            Self::Gemini => &[
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
            ],
            Self::DeepSeek => &["deepseek-chat", "deepseek-reasoner"],
            Self::Custom => &[],
        }
    }

    pub fn default_enabled_models(&self) -> &'static [&'static str] {
        match self {
            Self::Gemini => &[
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
            ],
            Self::DeepSeek => &["deepseek-chat", "deepseek-reasoner"],
            Self::Custom => &[],
        }
    }

    pub fn secret_account(self) -> &'static str {
        match self {
            Self::Gemini => "lexicon.api_key.gemini",
            Self::DeepSeek => "lexicon.api_key.deepseek",
            Self::Custom => "lexicon.api_key.custom",
        }
    }

    pub fn env_var_names(self) -> &'static [&'static str] {
        match self {
            Self::Gemini => &["GEMINI_API_KEY"],
            Self::DeepSeek => &["DEEPSEEK_API_KEY"],
            Self::Custom => &["OPENAI_API_KEY", "LEXICON_API_KEY"],
        }
    }

    pub fn supports_vision(self) -> bool {
        match self {
            Self::Gemini | Self::Custom => true,
            Self::DeepSeek => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeminiKeySource {
    Keychain,
    EnvVar,
}

impl GeminiKeySource {
    pub fn status_label(self) -> &'static str {
        match self {
            Self::Keychain => "已存于系统凭据库",
            Self::EnvVar => "来自环境变量",
        }
    }

    pub fn env_label(self, provider: LexiconProvider) -> String {
        match self {
            Self::Keychain => "已存于系统凭据库".into(),
            Self::EnvVar => format!("来自环境变量 {}", provider.env_var_names().join(" / ")),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PendingShellLookup {
    pub query: Option<String>,
    pub focus_term_name: Option<String>,
    pub open_book: bool,
}

#[derive(Debug, Clone)]
pub struct ArchiveLinkRequest {
    pub thread_id: String,
    pub turn: LexiconTurn,
    pub answer: LexiconAnswer,
    pub path: [String; 3],
    pub tags: Vec<String>,
    pub projects: Vec<String>,
    pub note: String,
}

pub(crate) fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub(crate) fn normalize_term_key(raw: &str) -> String {
    canonical_zh_key(raw)
}

fn is_cjk_char(c: char) -> bool {
    matches!(
        c as u32,
        0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xF900..=0xFAFF
            | 0x20000..=0x2CEAF
    )
}

fn split_base_and_parens(raw: &str) -> (String, Vec<String>) {
    let mut base = String::new();
    let mut parens = Vec::new();
    let mut current_paren = String::new();
    let mut depth = 0usize;

    for ch in raw.chars() {
        match ch {
            '(' | '（' | '[' | '【' => {
                if depth > 0 {
                    current_paren.push(' ');
                }
                depth += 1;
            }
            ')' | '）' | ']' | '】' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    let clean = current_paren.trim().to_string();
                    if !clean.is_empty() {
                        parens.push(clean);
                    }
                    current_paren.clear();
                } else {
                    current_paren.push(' ');
                }
            }
            _ => {
                if depth > 0 {
                    current_paren.push(ch);
                } else {
                    base.push(ch);
                }
            }
        }
    }
    if !current_paren.trim().is_empty() {
        parens.push(current_paren.trim().to_string());
    }
    (base, parens)
}

fn canonical_zh_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let (base, _) = split_base_and_parens(trimmed);
    let source = if base.trim().is_empty() {
        trimmed
    } else {
        base.trim()
    };

    let mut out = String::new();
    for ch in source.chars() {
        if ch.is_whitespace()
            || matches!(
                ch,
                '-' | '_'
                    | '·'
                    | '•'
                    | '\''
                    | '"'
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
                    | '「'
                    | '」'
                    | '『'
                    | '』'
            )
        {
            continue;
        }
        for lc in ch.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn push_en_candidate(keys: &mut Vec<String>, seg: &str, allow_two_char: bool) {
    let mut normalized = String::new();
    let mut prev_space = true;
    let mut has_ascii_alpha = false;

    for ch in seg.chars() {
        if is_cjk_char(ch) {
            return;
        }
        if ch.is_ascii_alphabetic() {
            has_ascii_alpha = true;
            normalized.push(ch.to_ascii_lowercase());
            prev_space = false;
        } else if ch.is_ascii_digit() {
            normalized.push(ch);
            prev_space = false;
        } else if ch.is_whitespace() || matches!(ch, '-' | '_' | '.' | ':') {
            if !prev_space {
                normalized.push(' ');
                prev_space = true;
            }
        }
    }

    let phrase = normalized.trim().to_string();
    if !has_ascii_alpha {
        return;
    }
    let min_len = if allow_two_char { 2 } else { 3 };
    if phrase.len() >= min_len && !keys.iter().any(|k| k == &phrase) {
        keys.push(phrase.clone());
    }

    if phrase.contains(' ') {
        let compact: String = phrase.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() >= 4 && !keys.iter().any(|k| k == &compact) {
            keys.push(compact);
        }
    }
}

fn canonical_en_keys(term_en: &str, term_zh: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let en_trimmed = term_en.trim();
    let exact_two_char = en_trimmed.len() == 2 && en_trimmed.chars().all(|c| c.is_ascii_alphabetic());

    if !en_trimmed.is_empty() {
        let (en_base, en_parens) = split_base_and_parens(en_trimmed);
        for part in en_base.split(['/', ';', '；', ',', '，', '、']) {
            push_en_candidate(&mut keys, part, exact_two_char);
        }
        for p in en_parens {
            for part in p.split(['/', ';', '；', ',', '，', '、']) {
                push_en_candidate(&mut keys, part, false);
            }
        }
    }

    let (_, zh_parens) = split_base_and_parens(term_zh);
    for p in zh_parens {
        for part in p.split(['/', ';', '；', ',', '，', '、']) {
            push_en_candidate(&mut keys, part, false);
        }
    }

    keys
}

/// 判断两条词条是否指向同一术语（支持中英文名、括号缩写、连字符与空格差异去重）。
pub fn terms_match_identity(zh_a: &str, en_a: &str, zh_b: &str, en_b: &str) -> bool {
    let ka = canonical_zh_key(zh_a);
    let kb = canonical_zh_key(zh_b);
    if !ka.is_empty() && ka == kb {
        return true;
    }
    let en_keys_a = canonical_en_keys(en_a, zh_a);
    if en_keys_a.is_empty() {
        return false;
    }
    let en_keys_b = canonical_en_keys(en_b, zh_b);
    en_keys_a
        .iter()
        .any(|k| en_keys_b.iter().any(|other| other == k))
}

fn dedup_clean(values: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for v in values {
        let clean = v.trim().to_string();
        if !clean.is_empty() && !out.iter().any(|x| x == &clean) {
            out.push(clean);
        }
    }
    out
}

pub fn parse_reverse_lookup_prefix(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix('?')
        .or_else(|| trimmed.strip_prefix('？'))
    {
        return Some(rest.trim());
    }
    let lower = trimmed.to_ascii_lowercase();
    for p in ["shuyu ", "term ", "lex ", "反查 ", "术语 ", "词典 "] {
        if lower.starts_with(p) {
            return Some(trimmed[p.len()..].trim());
        }
        if trimmed.starts_with(p) {
            return Some(trimmed[p.len()..].trim());
        }
    }
    None
}

pub fn is_lexicon_entry_keyword(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "shuyu" | "shuyubu" | "syb" | "lex" | "lexicon" | "term"
    ) || matches!(trimmed, "术语" | "术语簿" | "词典" | "反查")
        || ["shuyubu", "lexicon", "术语簿"]
            .iter()
            .any(|kw| kw.starts_with(&lower) || kw.starts_with(trimmed))
            && trimmed.chars().count() >= 2
}

pub fn save_provider_api_key(provider: LexiconProvider, raw_key: &str) -> Result<(), String> {
    let trimmed = raw_key.trim();
    if trimmed.is_empty() {
        return Err("API Key 不能为空".into());
    }
    save_secret(provider.secret_account(), trimmed.as_bytes())
        .map_err(|e| format!("写入系统凭据库失败：{e}"))
}

pub fn clear_provider_api_key(provider: LexiconProvider) -> Result<(), String> {
    let res = delete_secret(provider.secret_account())
        .map_err(|e| format!("清理系统凭据库失败：{e}"));
    if provider == LexiconProvider::Gemini {
        let _ = delete_secret(SECRET_ACCOUNT_GEMINI_KEY);
    }
    res
}

fn resolve_provider_api_key_with<FLoad, FEnv>(
    provider: LexiconProvider,
    mut load_fn: FLoad,
    mut env_fn: FEnv,
) -> Option<(String, GeminiKeySource)>
where
    FLoad: FnMut(&str) -> Option<String>,
    FEnv: FnMut(&str) -> Option<String>,
{
    if let Some(val) = load_fn(provider.secret_account())
        && !val.trim().is_empty()
    {
        return Some((val.trim().to_string(), GeminiKeySource::Keychain));
    }
    if provider == LexiconProvider::Gemini
        && let Some(val) = load_fn(SECRET_ACCOUNT_GEMINI_KEY)
        && !val.trim().is_empty()
    {
        return Some((val.trim().to_string(), GeminiKeySource::Keychain));
    }
    for env_name in provider.env_var_names() {
        if let Some(val) = env_fn(env_name)
            && !val.trim().is_empty()
        {
            return Some((val.trim().to_string(), GeminiKeySource::EnvVar));
        }
    }
    None
}

pub fn resolve_provider_api_key(provider: LexiconProvider) -> Option<(String, GeminiKeySource)> {
    resolve_provider_api_key_with(
        provider,
        |account| {
            load_secret(account)
                .ok()
                .flatten()
                .and_then(|bytes| String::from_utf8(bytes).ok())
        },
        |name| std::env::var(name).ok(),
    )
}

pub fn provider_key_source(provider: LexiconProvider) -> Option<GeminiKeySource> {
    resolve_provider_api_key(provider).map(|(_, src)| src)
}

pub fn save_gemini_api_key(raw_key: &str) -> Result<(), String> {
    save_provider_api_key(LexiconProvider::Gemini, raw_key)
}

pub fn clear_gemini_api_key() -> Result<(), String> {
    clear_provider_api_key(LexiconProvider::Gemini)
}

pub fn resolve_gemini_api_key() -> Option<(String, GeminiKeySource)> {
    resolve_provider_api_key(LexiconProvider::Gemini)
}

pub fn gemini_key_source() -> Option<GeminiKeySource> {
    provider_key_source(LexiconProvider::Gemini)
}

#[derive(Clone)]
pub struct LexiconHandle {
    storage: Arc<ScopedStorage>,
    archived: Arc<RwLock<Vec<ArchivedTerm>>>,
    threads: Arc<RwLock<Vec<LexiconThread>>>,
    pending_shell: Arc<RwLock<Option<PendingShellLookup>>>,
    version: Arc<AtomicU64>,
}

impl LexiconHandle {
    /// 初始化术语簿本地存储：
    /// - 绝不向产品存储写入任何模拟/示例种子数据；
    /// - 若存在旧版 `cards_v1` 用户数据且尚无 `archive_v2`，平滑无损迁移，保护用户数据。
    pub fn new(storage: Arc<ScopedStorage>) -> Self {
        let archived = match storage.get_kv(MODULE_ID, STORAGE_KEY_ARCHIVE_V2) {
            Ok(Some(raw)) => serde_json::from_str::<Vec<ArchivedTerm>>(&raw).unwrap_or_default(),
            Ok(None) => {
                if let Ok(Some(legacy_raw)) =
                    storage.get_kv(MODULE_ID, STORAGE_KEY_LEGACY_CARDS_V1)
                    && let Ok(legacy_cards) = serde_json::from_str::<Vec<LegacyCardV1>>(&legacy_raw)
                    && !legacy_cards.is_empty()
                {
                    let migrated: Vec<ArchivedTerm> = legacy_cards
                        .into_iter()
                        .filter(|c| !c.term_zh.trim().is_empty())
                        .map(convert_legacy_v1_card)
                        .collect();
                    if let Ok(json) = serde_json::to_string(&migrated) {
                        let _ = storage.put_kv(MODULE_ID, STORAGE_KEY_ARCHIVE_V2, &json);
                    }
                    migrated
                } else {
                    Vec::new()
                }
            }
            Err(_) => Vec::new(),
        };

        let threads = storage
            .get_kv(MODULE_ID, STORAGE_KEY_THREADS_V2)
            .ok()
            .flatten()
            .and_then(|raw| serde_json::from_str::<Vec<LexiconThread>>(&raw).ok())
            .unwrap_or_default();

        Self {
            storage,
            archived: Arc::new(RwLock::new(archived)),
            threads: Arc::new(RwLock::new(threads)),
            pending_shell: Arc::new(RwLock::new(None)),
            version: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }

    pub fn count(&self) -> usize {
        self.archived.read().map(|g| g.len()).unwrap_or(0)
    }

    /// 保留给设置页展示（新版取消自动待查清单，固定返回 0）。
    pub fn watchlist_count(&self) -> usize {
        0
    }

    pub fn list_archived(&self) -> Vec<ArchivedTerm> {
        self.archived.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn list_threads(&self) -> Vec<LexiconThread> {
        self.threads.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn get_archived_by_name(&self, term_zh: &str) -> Option<ArchivedTerm> {
        let key = normalize_term_key(term_zh);
        if key.is_empty() {
            return None;
        }
        self.archived
            .read()
            .ok()?
            .iter()
            .find(|e| normalize_term_key(&e.term_zh) == key)
            .cloned()
    }

    /// 按中英文词头、括号缩写与规范化形式命中已归档记录，避免同一概念重复关联。
    pub fn find_matching_archived(&self, term_zh: &str, term_en: &str) -> Option<ArchivedTerm> {
        if term_zh.trim().is_empty() && term_en.trim().is_empty() {
            return None;
        }
        self.archived
            .read()
            .ok()?
            .iter()
            .find(|e| terms_match_identity(&e.term_zh, &e.term_en, term_zh, term_en))
            .cloned()
    }

    /// 当新回答命中已有归档词条时，静默把本轮问答挂入该词条的关联问答，不覆盖用户原有词头、分类与备注。
    pub fn attach_turn_if_archived(
        &self,
        thread_id: &str,
        turn: &LexiconTurn,
        answer: &LexiconAnswer,
    ) -> Option<ArchivedTerm> {
        let (matched, maybe_snapshot) = {
            let Ok(mut guard) = self.archived.write() else {
                return None;
            };
            let pos = guard.iter().position(|e| {
                terms_match_identity(&e.term_zh, &e.term_en, &answer.term_zh, &answer.term_en)
            })?;
            let entry = &mut guard[pos];
            let mut changed = false;

            if !entry.linked_turns.iter().any(|lt| lt.turn_id == turn.id) {
                entry.linked_turns.push(LinkedTurnRecord {
                    thread_id: thread_id.to_string(),
                    turn_id: turn.id.clone(),
                    turn: turn.clone(),
                });
                changed = true;
            }
            if entry.term_en.trim().is_empty() && !answer.term_en.trim().is_empty() {
                entry.term_en = answer.term_en.trim().to_string();
                changed = true;
            }
            for tag in &answer.tags {
                let clean = tag.trim();
                if !clean.is_empty() && !entry.tags.iter().any(|t| t == clean) {
                    entry.tags.push(clean.to_string());
                    changed = true;
                }
            }
            for proj in &answer.projects {
                let clean = proj.trim();
                if !clean.is_empty() && !entry.projects.iter().any(|p| p == clean) {
                    entry.projects.push(clean.to_string());
                    changed = true;
                }
            }

            let cloned = entry.clone();
            let snap = if changed { Some(guard.clone()) } else { None };
            (cloned, snap)
        };

        if let Some(snapshot) = maybe_snapshot {
            self.persist_archived(&snapshot);
        }
        Some(matched)
    }

    pub fn get_archived_by_id(&self, id: &str) -> Option<ArchivedTerm> {
        self.archived
            .read()
            .ok()?
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }

    pub fn get_thread(&self, thread_id: &str) -> Option<LexiconThread> {
        self.threads
            .read()
            .ok()?
            .iter()
            .find(|t| t.id == thread_id)
            .cloned()
    }

    pub fn is_turn_linked(&self, term_zh: &str, turn_id: &str) -> bool {
        let key = normalize_term_key(term_zh);
        self.archived
            .read()
            .map(|g| {
                g.iter().any(|e| {
                    normalize_term_key(&e.term_zh) == key
                        && e.linked_turns.iter().any(|lt| lt.turn_id == turn_id)
                })
            })
            .unwrap_or(false)
    }

    pub fn upsert_thread(&self, mut thread: LexiconThread) {
        thread.updated_at_ms = now_epoch_ms();
        let snapshot = {
            let Ok(mut guard) = self.threads.write() else {
                return;
            };
            guard.retain(|t| t.id != thread.id);
            guard.insert(0, thread);
            if guard.len() > MAX_STORED_THREADS {
                guard.truncate(MAX_STORED_THREADS);
            }
            guard.clone()
        };
        self.persist_threads(&snapshot);
    }

    pub fn update_thread_turn_tune(&self, thread_id: &str, turn_id: &str, tune: f32) {
        let snapshot = {
            let Ok(mut guard) = self.threads.write() else {
                return;
            };
            let Some(thread) = guard.iter_mut().find(|t| t.id == thread_id) else {
                return;
            };
            let Some(turn) = thread.turns.iter_mut().find(|t| t.id == turn_id) else {
                return;
            };
            turn.tune = Some(tune);
            guard.clone()
        };
        self.persist_threads(&snapshot);
    }

    pub fn update_archived_tune(&self, term_zh: &str, tune: f32) {
        let key = normalize_term_key(term_zh);
        let snapshot = {
            let Ok(mut guard) = self.archived.write() else {
                return;
            };
            let Some(entry) = guard
                .iter_mut()
                .find(|e| normalize_term_key(&e.term_zh) == key)
            else {
                return;
            };
            entry.tune = Some(tune);
            if let Some(last) = entry.linked_turns.last_mut() {
                last.turn.tune = Some(tune);
            }
            guard.clone()
        };
        self.persist_archived(&snapshot);
    }

    /// 显式关联候选归档：
    /// - 同词复用（支持中英文词头与括号缩写匹配），不重复建词；
    /// - 保留已有原问答并追加本轮问答，合并标签/项目，更新分类与备注。
    pub fn link_turn_to_archive(&self, req: ArchiveLinkRequest) -> ArchivedTerm {
        let ts = now_epoch_ms();
        let standalone_answer = req.answer.standalone();
        let norm_path = normalize_path(&req.path);
        let clean_tags = dedup_clean(req.tags);
        let clean_projects = dedup_clean(req.projects);
        let clean_note = req.note.trim().to_string();

        let record = LinkedTurnRecord {
            thread_id: req.thread_id,
            turn_id: req.turn.id.clone(),
            turn: req.turn.clone(),
        };

        let (saved, snapshot) = {
            let Ok(mut guard) = self.archived.write() else {
                return ArchivedTerm {
                    id: format!("lex.{ts}"),
                    term_zh: standalone_answer.term_zh.clone(),
                    term_en: standalone_answer.term_en.clone(),
                    path: norm_path,
                    tags: clean_tags,
                    projects: clean_projects,
                    note: clean_note,
                    linked_turns: vec![record],
                    latest_answer: standalone_answer,
                    latest_model: req.turn.model,
                    tune: req.turn.tune,
                    updated_at_ms: ts,
                };
            };

            if let Some(pos) = guard.iter().position(|e| {
                terms_match_identity(
                    &e.term_zh,
                    &e.term_en,
                    &standalone_answer.term_zh,
                    &standalone_answer.term_en,
                )
            }) {
                let mut existing = guard.remove(pos);
                existing.path = norm_path;
                existing.tags = clean_tags;
                existing.projects = clean_projects;
                existing.note = clean_note;
                if !existing
                    .linked_turns
                    .iter()
                    .any(|lt| lt.turn_id == record.turn_id)
                {
                    existing.linked_turns.push(record);
                }
                existing.latest_answer = standalone_answer;
                existing.latest_model = req.turn.model;
                if req.turn.tune.is_some() {
                    existing.tune = req.turn.tune;
                }
                existing.updated_at_ms = ts;
                guard.insert(0, existing.clone());
                (existing, guard.clone())
            } else {
                let entry = ArchivedTerm {
                    id: format!("lex.{ts}"),
                    term_zh: standalone_answer.term_zh.clone(),
                    term_en: standalone_answer.term_en.clone(),
                    path: norm_path,
                    tags: clean_tags,
                    projects: clean_projects,
                    note: clean_note,
                    linked_turns: vec![record],
                    latest_answer: standalone_answer,
                    latest_model: req.turn.model,
                    tune: req.turn.tune,
                    updated_at_ms: ts,
                };
                guard.insert(0, entry.clone());
                (entry, guard.clone())
            }
        };

        self.persist_archived(&snapshot);
        saved
    }

    /// 仅编辑已归档词条的三级分类、标签、项目、备注，保持原始问答不变。
    pub fn edit_archived_metadata(
        &self,
        term_zh: &str,
        path: [String; 3],
        tags: Vec<String>,
        projects: Vec<String>,
        note: String,
    ) -> Option<ArchivedTerm> {
        let key = normalize_term_key(term_zh);
        let norm_path = normalize_path(&path);
        let (updated, snapshot) = {
            let Ok(mut guard) = self.archived.write() else {
                return None;
            };
            let entry = guard
                .iter_mut()
                .find(|e| normalize_term_key(&e.term_zh) == key)?;
            entry.path = norm_path;
            entry.tags = dedup_clean(tags);
            entry.projects = dedup_clean(projects);
            entry.note = note.trim().to_string();
            entry.updated_at_ms = now_epoch_ms();
            (entry.clone(), guard.clone())
        };
        self.persist_archived(&snapshot);
        Some(updated)
    }

    /// 从词库移除归档与备注（原对话线程完整保留）。
    pub fn remove_archived(&self, term_zh: &str) -> bool {
        let key = normalize_term_key(term_zh);
        let snapshot = {
            let Ok(mut guard) = self.archived.write() else {
                return false;
            };
            let before = guard.len();
            guard.retain(|e| normalize_term_key(&e.term_zh) != key);
            if guard.len() == before {
                return false;
            }
            guard.clone()
        };
        self.persist_archived(&snapshot);
        true
    }

    pub fn distinct_tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(guard) = self.archived.read() {
            for e in guard.iter() {
                for t in &e.tags {
                    if !out.iter().any(|x| x == t) {
                        out.push(t.clone());
                    }
                }
            }
        }
        out
    }

    pub fn distinct_projects(&self) -> Vec<String> {
        let mut out = Vec::new();
        if let Ok(guard) = self.archived.read() {
            for e in guard.iter() {
                for p in &e.projects {
                    if !out.iter().any(|x| x == p) {
                        out.push(p.clone());
                    }
                }
            }
        }
        out
    }

    pub fn search_archived(&self, query: &str) -> Vec<ArchivedTerm> {
        let items = self.list_archived();
        let q = query.trim();
        if q.is_empty() {
            return items;
        }
        let mut scored: Vec<(u32, usize, ArchivedTerm)> = items
            .into_iter()
            .enumerate()
            .filter_map(|(idx, entry)| {
                let score = score_archived_against_query(&entry, q)?;
                Some((score, idx, entry))
            })
            .collect();
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, e)| e).collect()
    }

    pub fn set_pending_shell(&self, pending: PendingShellLookup) {
        if let Ok(mut guard) = self.pending_shell.write() {
            *guard = Some(pending);
        }
    }

    pub fn take_pending_shell(&self) -> Option<PendingShellLookup> {
        self.pending_shell
            .write()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    pub fn export_bundle_json(&self) -> Result<String, String> {
        let bundle = LexiconExportBundleV2 {
            schema_version: 2,
            archived: self.list_archived(),
            threads: self.list_threads(),
        };
        serde_json::to_string_pretty(&bundle).map_err(|e| format!("序列化词库失败：{e}"))
    }

    pub fn import_bundle_json(&self, raw: &str) -> Result<usize, String> {
        let trimmed = raw.trim();
        if let Ok(bundle) = serde_json::from_str::<LexiconExportBundleV2>(trimmed) {
            let mut imported = 0usize;
            for thread in bundle.threads {
                if !thread.turns.is_empty() {
                    self.upsert_thread(thread);
                }
            }
            for entry in bundle.archived {
                if !entry.term_zh.trim().is_empty() {
                    self.merge_imported_archived(entry);
                    imported += 1;
                }
            }
            return Ok(imported);
        }
        if let Ok(legacy) = serde_json::from_str::<LegacyExportBundleV1>(trimmed) {
            let mut imported = 0usize;
            for card in legacy.cards {
                if !card.term_zh.trim().is_empty() {
                    self.merge_imported_archived(convert_legacy_v1_card(card));
                    imported += 1;
                }
            }
            return Ok(imported);
        }
        if let Ok(legacy_cards) = serde_json::from_str::<Vec<LegacyCardV1>>(trimmed) {
            let mut imported = 0usize;
            for card in legacy_cards {
                if !card.term_zh.trim().is_empty() {
                    self.merge_imported_archived(convert_legacy_v1_card(card));
                    imported += 1;
                }
            }
            return Ok(imported);
        }
        Err("无法解析术语簿 JSON 文件格式".into())
    }

    fn merge_imported_archived(&self, mut entry: ArchivedTerm) {
        entry.path = normalize_path(&entry.path);
        let norm_name = normalize_term_key(&entry.term_zh);
        let snapshot = {
            let Ok(mut guard) = self.archived.write() else {
                return;
            };
            if let Some(existing) = guard
                .iter_mut()
                .find(|e| normalize_term_key(&e.term_zh) == norm_name)
            {
                existing.path = entry.path;
                let mut merged_tags = existing.tags.clone();
                merged_tags.extend(entry.tags);
                existing.tags = dedup_clean(merged_tags);
                let mut merged_projects = existing.projects.clone();
                merged_projects.extend(entry.projects);
                existing.projects = dedup_clean(merged_projects);
                if !entry.note.trim().is_empty() {
                    existing.note = entry.note;
                }
                for lt in entry.linked_turns {
                    if !existing
                        .linked_turns
                        .iter()
                        .any(|cur| cur.turn_id == lt.turn_id)
                    {
                        existing.linked_turns.push(lt);
                    }
                }
                existing.updated_at_ms = now_epoch_ms();
            } else {
                guard.insert(0, entry);
            }
            guard.clone()
        };
        self.persist_archived(&snapshot);
    }

    pub fn export_all_markdown(&self) -> String {
        let items = self.list_archived();
        if items.is_empty() {
            return "# 桌角术语簿\n\n暂无已归档术语。\n".into();
        }
        let mut out = vec![format!("# 桌角术语簿（共 {} 条）", items.len())];
        for item in items {
            out.push(item.to_markdown());
        }
        out.join("\n\n---\n\n")
    }

    fn persist_archived(&self, snapshot: &[ArchivedTerm]) {
        if let Ok(json) = serde_json::to_string(snapshot) {
            let _ = self.storage.put_kv(MODULE_ID, STORAGE_KEY_ARCHIVE_V2, &json);
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }

    fn persist_threads(&self, snapshot: &[LexiconThread]) {
        if let Ok(json) = serde_json::to_string(snapshot) {
            let _ = self.storage.put_kv(MODULE_ID, STORAGE_KEY_THREADS_V2, &json);
        }
        self.version.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn archived_matches_filter_query(entry: &ArchivedTerm, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let mut parts: Vec<&str> = vec![
        &entry.term_zh,
        &entry.term_en,
        &entry.latest_answer.one_liner,
        &entry.path[0],
        &entry.path[1],
        &entry.path[2],
        &entry.note,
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
}

fn score_archived_against_query(entry: &ArchivedTerm, q: &str) -> Option<u32> {
    let mut best: Option<u32> = if entry.term_zh.eq_ignore_ascii_case(q)
        || (!entry.term_en.is_empty() && entry.term_en.eq_ignore_ascii_case(q))
    {
        Some(300)
    } else {
        None
    };

    let mut bump = |cand: Option<u32>, bonus: u32| {
        if let Some(s) = cand {
            let v = s.saturating_add(bonus);
            best = Some(best.map_or(v, |cur| cur.max(v)));
        }
    };

    bump(fuzzy_match_score(q, &entry.term_zh), 36);
    if !entry.term_en.is_empty() {
        bump(fuzzy_match_score(q, &entry.term_en), 28);
    }
    for seg in &entry.path {
        bump(fuzzy_match_score(q, seg), 14);
    }
    bump(fuzzy_match_score(q, &entry.latest_answer.one_liner), 8);
    for t in &entry.tags {
        bump(fuzzy_match_score(q, t), 18);
    }
    for p in &entry.projects {
        bump(fuzzy_match_score(q, p), 18);
    }
    if !entry.note.is_empty() {
        bump(fuzzy_match_score(q, &entry.note), 16);
    }
    for lt in &entry.linked_turns {
        bump(fuzzy_match_score(q, &lt.turn.q), 20);
    }
    best
}

pub struct LexiconModule {
    manifest: ModuleManifest,
    handle: LexiconHandle,
}

impl LexiconModule {
    pub fn new(handle: LexiconHandle) -> Self {
        Self {
            manifest: ModuleManifest {
                id: MODULE_ID,
                name: "术语簿",
                icon: "bookmark",
                triggers: &["shuyu", "shuyubu", "syb", "lex", "lexicon", "term", "术语", "术语簿", "词典", "反查"],
                capabilities: &[],
                required_permissions: &[],
                supported_os: SupportedOs::All,
                default_enabled: true,
                core_locked: false,
                mcp_policy: McpExposurePolicy::Disabled,
            },
            handle,
        }
    }

    pub fn handle(&self) -> &LexiconHandle {
        &self.handle
    }
}

impl NookimModule for LexiconModule {
    fn manifest(&self) -> &ModuleManifest {
        &self.manifest
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let raw = input.raw_input.trim();
        if raw.is_empty() {
            return Vec::new();
        }

        let mut hits = Vec::new();

        // 1. 显式提问前缀：`? 描述` / `？描述` / `shuyu 描述` / `term 描述` / `术语 描述` / `反查 描述`
        if let Some(desc) = parse_reverse_lookup_prefix(raw) {
            if desc.is_empty() {
                hits.push(QueryHit {
                    module_id: MODULE_ID.into(),
                    id: "lexicon.entry".into(),
                    icon: "bookmark".into(),
                    icon_image: None,
                    title: "术语簿".into(),
                    meta: Some("向 AI 提问，查找术语".into()),
                    inline_answer: None,
                    score: 970,
                    signal: RowSignal::None,
                    primary_action: Action {
                        id: ACTION_ID_OPEN.into(),
                        label: "进入".into(),
                        icon: "bookmark".into(),
                        shortcut: None,
                        requires_confirmation: false,
                    },
                    secondary_actions: Vec::new(),
                });
                return hits;
            }

            hits.push(QueryHit {
                module_id: MODULE_ID.into(),
                id: format!("lookup:{desc}"),
                icon: "sparkles".into(),
                icon_image: None,
                title: format!("向 AI 提问：{desc}"),
                meta: Some("术语簿 · 识别标准术语并生成结构化短卡".into()),
                inline_answer: None,
                score: 990,
                signal: RowSignal::None,
                primary_action: Action {
                    id: format!("{ACTION_ID_LOOKUP}:{desc}"),
                    label: "提问".into(),
                    icon: "sparkles".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });

            for entry in self.handle.search_archived(desc).into_iter().take(3) {
                hits.push(archived_to_query_hit(&entry, 900));
            }
            return hits;
        }

        // 2. 主搜索 `shuyu` / `shuyubu` / `syb` / `术语簿` / `lexicon` 入口（高分置顶，回车进入并聚焦提问）
        if is_lexicon_entry_keyword(raw) {
            hits.push(QueryHit {
                module_id: MODULE_ID.into(),
                id: "lexicon.entry".into(),
                icon: "bookmark".into(),
                icon_image: None,
                title: "术语簿".into(),
                meta: Some(format!("向 AI 提问，查找术语 · 已归档 {} 个", self.handle.count())),
                inline_answer: None,
                score: 960,
                signal: RowSignal::None,
                primary_action: Action {
                    id: ACTION_ID_OPEN.into(),
                    label: "进入".into(),
                    icon: "bookmark".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
        }

        // 3. 直搜本地已归档术语
        for (idx, entry) in self.handle.search_archived(raw).into_iter().take(4).enumerate() {
            let score = 460u32.saturating_sub(idx as u32 * 12);
            hits.push(archived_to_query_hit(&entry, score));
        }

        hits
    }

    fn open_surface(
        &self,
        _entry_id: &str,
        _payload: Option<Payload>,
        _ctx: &ModuleContext,
    ) -> ModuleResult<UiSurfaceHandle> {
        let items = self.handle.list_archived();
        let rows: Vec<ListRow> = items
            .iter()
            .map(|c| ListRow {
                id: c.id.clone(),
                icon: "bookmark".into(),
                title: c.term_zh.clone(),
                meta: Some(format_path(&c.path)),
                shortcut: None,
                signal: RowSignal::None,
            })
            .collect();
        let preview = items
            .first()
            .map(|c| PreviewContent::PlainText(c.to_markdown()));
        Ok(UiSurfaceHandle::new(
            MODULE_ID,
            SURFACE_ID_MAIN,
            UiSurfaceSpec::MasterDetail(MasterDetailData {
                rows,
                selected_index: 0,
                preview,
            }),
        ))
    }

    fn execute(
        &self,
        action_id: &str,
        payload: Payload,
        ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        if action_id == ACTION_ID_OPEN {
            self.handle.set_pending_shell(PendingShellLookup {
                query: None,
                focus_term_name: None,
                open_book: false,
            });
            return self
                .open_surface(SURFACE_ID_MAIN, Some(payload), ctx)
                .map(ActionOutcome::OpenSurface);
        }
        if let Some(desc) = action_id.strip_prefix(&format!("{ACTION_ID_LOOKUP}:")) {
            self.handle.set_pending_shell(PendingShellLookup {
                query: Some(desc.trim().to_string()),
                focus_term_name: None,
                open_book: false,
            });
            return self
                .open_surface(SURFACE_ID_MAIN, None, ctx)
                .map(ActionOutcome::OpenSurface);
        }
        if let Some(card_id) = action_id.strip_prefix(&format!("{ACTION_ID_OPEN_CARD}:")) {
            let term_name = self
                .handle
                .get_archived_by_id(card_id)
                .map(|e| e.term_zh);
            self.handle.set_pending_shell(PendingShellLookup {
                query: None,
                focus_term_name: term_name,
                open_book: false,
            });
            return self
                .open_surface(SURFACE_ID_MAIN, None, ctx)
                .map(ActionOutcome::OpenSurface);
        }
        if let Some(card_id) = action_id.strip_prefix(&format!("{ACTION_ID_PASTE}:")) {
            let entry = self
                .handle
                .get_archived_by_id(card_id)
                .ok_or_else(|| ModuleError::InvalidPayload(format!("未找到术语: {card_id}")))?;
            return Ok(ActionOutcome::AutoPaste(entry.paste_text()));
        }
        if let Some(card_id) = action_id.strip_prefix(&format!("{ACTION_ID_COPY_EN}:")) {
            let entry = self
                .handle
                .get_archived_by_id(card_id)
                .ok_or_else(|| ModuleError::InvalidPayload(format!("未找到术语: {card_id}")))?;
            let text = if entry.term_en.trim().is_empty() {
                entry.term_zh
            } else {
                entry.term_en
            };
            return Ok(ActionOutcome::CopyToClipboard(text));
        }
        if let Some(card_id) = action_id.strip_prefix(&format!("{ACTION_ID_COPY_MD}:")) {
            let entry = self
                .handle
                .get_archived_by_id(card_id)
                .ok_or_else(|| ModuleError::InvalidPayload(format!("未找到术语: {card_id}")))?;
            return Ok(ActionOutcome::CopyToClipboard(entry.to_markdown()));
        }
        Err(ModuleError::InvalidPayload(format!(
            "未知术语簿动作: {action_id}"
        )))
    }
}

fn archived_to_query_hit(entry: &ArchivedTerm, score: u32) -> QueryHit {
    let title = if entry.term_en.trim().is_empty() {
        entry.term_zh.clone()
    } else {
        format!("{} · {}", entry.term_zh, entry.term_en)
    };
    QueryHit {
        module_id: MODULE_ID.into(),
        id: format!("card:{}", entry.id),
        icon: "bookmark".into(),
        icon_image: None,
        title,
        meta: Some(format!("[{}] {}", format_path(&entry.path), entry.latest_answer.one_liner)),
        inline_answer: None,
        score,
        signal: RowSignal::None,
        primary_action: Action {
            id: format!("{ACTION_ID_PASTE}:{}", entry.id),
            label: "回贴".into(),
            icon: "copy".into(),
            shortcut: None,
            requires_confirmation: false,
        },
        secondary_actions: vec![
            Action {
                id: format!("{ACTION_ID_OPEN_CARD}:{}", entry.id),
                label: "查看详情".into(),
                icon: "bookmark".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("{ACTION_ID_COPY_EN}:{}", entry.id),
                label: "复制英文名".into(),
                icon: "copy".into(),
                shortcut: None,
                requires_confirmation: false,
            },
            Action {
                id: format!("{ACTION_ID_COPY_MD}:{}", entry.id),
                label: "复制整卡".into(),
                icon: "clipboard".into(),
                shortcut: None,
                requires_confirmation: false,
            },
        ],
    }
}

pub fn active_preset_or_default(
    presets: &[LexiconPreset],
    selected_id: &str,
) -> LexiconPreset {
    presets
        .iter()
        .find(|p| p.id == selected_id)
        .cloned()
        .or_else(|| presets.first().cloned())
        .unwrap_or_else(|| {
            nookim_kernel::default_lexicon_presets()
                .into_iter()
                .next()
                .expect("at least one built-in lexicon preset")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_answer(name: &str, en: &str, path: [&str; 3], tags: &[&str], projects: &[&str]) -> LexiconAnswer {
        LexiconAnswer {
            term_zh: name.into(),
            term_en: en.into(),
            one_liner: format!("{name} 的一句话定义"),
            ambiguity_note: None,
            anchor: LexiconAnchor::Sequence {
                steps: vec!["第一步".into(), "第二步".into(), "第三步".into()],
            },
            ai_prompt: String::new(),
            lens: vec![
                LensPoint {
                    label: "呈现效果".into(),
                    text: "效果说明".into(),
                },
                LensPoint {
                    label: "实现要点".into(),
                    text: "实现说明".into(),
                },
            ],
            confusable: "A ≠ B".into(),
            next_terms: vec![],
            path: [path[0].into(), path[1].into(), path[2].into()],
            tags: tags.iter().map(|s| (*s).to_string()).collect(),
            projects: projects.iter().map(|s| (*s).to_string()).collect(),
            related_terms: Vec::new(),
        }
    }

    #[test]
    fn standalone_clears_related_terms_and_archive_exports_ai_prompt() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);

        let related = sample_answer(
            "无谓重渲染",
            "Unnecessary Re-render",
            ["技术", "前端", "状态管理"],
            &["渲染优化"],
            &[],
        );
        let mut main = sample_answer(
            "布局偏移",
            "Layout Shift",
            ["设计", "交互设计", "操作反馈"],
            &["界面跳动"],
            &[],
        );
        main.ai_prompt = "点击按钮后，下面的内容会突然往下跳。帮我检查是什么改变了大小。".into();
        main.related_terms = vec![related];

        let isolated = main.standalone();
        assert!(isolated.related_terms.is_empty());
        assert_eq!(isolated.ai_prompt, main.ai_prompt);

        let turn = LexiconTurn {
            id: "t_multi".into(),
            q: "点击按钮下面跳了叫什么？".into(),
            model: "gemini-4-hydrogen".into(),
            refs: vec![],
            result: Some(LexiconTurnResult::Answer(main.clone())),
            tune: None,
            created_at_ms: 100,
        };
        let archived = handle.link_turn_to_archive(ArchiveLinkRequest {
            thread_id: "th_multi".into(),
            turn,
            answer: main,
            path: ["设计".into(), "交互设计".into(), "操作反馈".into()],
            tags: vec!["界面跳动".into()],
            projects: vec![],
            note: String::new(),
        });
        assert!(archived.latest_answer.related_terms.is_empty());
        let md = archived.to_markdown();
        assert!(md.contains("- **对 AI 说**：点击按钮后，下面的内容会突然往下跳。帮我检查是什么改变了大小。"));

        let legacy_stored_json = json!({
            "term_zh": "旧词条",
            "term_en": "Legacy",
            "one_liner": "旧版存档缺少新字段",
            "anchor": {"type": "sequence", "steps": []},
            "path": ["技术", "前端", "状态管理"]
        })
        .to_string();
        let restored: LexiconAnswer = serde_json::from_str(&legacy_stored_json).unwrap();
        assert!(restored.ai_prompt.is_empty());
        assert!(restored.related_terms.is_empty());
    }

    #[test]
    fn fresh_storage_starts_empty_without_mock_data() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);
        assert_eq!(handle.count(), 0);
        assert!(handle.list_archived().is_empty());
        assert!(handle.list_threads().is_empty());
    }

    #[test]
    fn legacy_v1_cards_migrate_without_data_loss() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let legacy_json = json!([
            {
                "id": "lex.legacy1",
                "term_zh": "保底分成",
                "term_en": "Minimum Guarantee",
                "domain": "商业授权",
                "one_liner": "先付最低保底金超额再抽成",
                "anchor_kind": "ledger",
                "anchor_text": "先付 10 万，超额按 10% 抽成，到期不退",
                "lens_slots": [{"label": "利益", "content": "锁定保底收入"}],
                "confusable": "保底 ≠ 买断",
                "query_anchors": ["IP联名先给保底再抽成叫什么"],
                "user_note": "客户A项目用过",
                "updated_at_ms": 1700000000000u64
            }
        ])
        .to_string();
        storage
            .put_kv(MODULE_ID, STORAGE_KEY_LEGACY_CARDS_V1, &legacy_json)
            .unwrap();

        let handle = LexiconHandle::new(storage);
        assert_eq!(handle.count(), 1);
        let entry = handle.get_archived_by_name("保底分成").unwrap();
        assert_eq!(entry.note, "客户A项目用过");
        assert_eq!(entry.path[0], "商业");
        assert_eq!(entry.linked_turns.len(), 1);
    }

    #[test]
    fn archive_reuses_same_term_preserves_turns_and_removal_keeps_thread() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);

        let ans = sample_answer("套色偏移", "Print Misregistration", ["设计", "视觉设计", "印刷效果"], &["印刷风格"], &["克哩哩"]);
        let turn1 = LexiconTurn {
            id: "t1".into(),
            q: "字标下面露出一层朱橙色叫什么？".into(),
            model: "gemini-3.8-flash".into(),
            refs: vec![],
            result: Some(LexiconTurnResult::Answer(ans.clone())),
            tune: Some(5.0),
            created_at_ms: 1,
        };
        let turn2 = LexiconTurn {
            id: "t2".into(),
            q: "海报印刷错位重影怎么说？".into(),
            model: "gemini-3.8-flash".into(),
            refs: vec![],
            result: Some(LexiconTurnResult::Answer(ans.clone())),
            tune: Some(7.0),
            created_at_ms: 2,
        };
        handle.upsert_thread(LexiconThread {
            id: "th1".into(),
            turns: vec![turn1.clone(), turn2.clone()],
            updated_at_ms: 2,
        });

        handle.link_turn_to_archive(ArchiveLinkRequest {
            thread_id: "th1".into(),
            turn: turn1,
            answer: ans.clone(),
            path: ans.path.clone(),
            tags: vec!["印刷风格".into()],
            projects: vec!["克哩哩".into()],
            note: "首轮备注".into(),
        });
        assert_eq!(handle.count(), 1);
        assert!(handle.is_turn_linked("套色偏移", "t1"));

        // 同一术语再次关联：复用同词，累计原问答
        handle.link_turn_to_archive(ArchiveLinkRequest {
            thread_id: "th1".into(),
            turn: turn2,
            answer: ans.clone(),
            path: ans.path.clone(),
            tags: vec!["印刷风格".into(), "字标设计".into()],
            projects: vec!["克哩哩".into(), "桌角".into()],
            note: "更新备注".into(),
        });
        assert_eq!(handle.count(), 1);
        let entry = handle.get_archived_by_name("套色偏移").unwrap();
        assert_eq!(entry.linked_turns.len(), 2);
        assert_eq!(entry.projects, vec!["克哩哩", "桌角"]);

        // 移除归档时保留原对话
        assert!(handle.remove_archived("套色偏移"));
        assert_eq!(handle.count(), 0);
        assert_eq!(handle.list_threads().len(), 1);
    }

    #[test]
    fn main_search_shuyu_and_prefix_lookup_hits() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);
        let module = LexiconModule::new(handle);

        let hits = module.query(&QueryContext {
            raw_input: "shuyu".into(),
            clipboard: None,
        });
        assert!(!hits.is_empty());
        assert_eq!(hits[0].primary_action.id, ACTION_ID_OPEN);
        assert_eq!(hits[0].primary_action.label, "进入");

        let lookup_hits = module.query(&QueryContext {
            raw_input: "shuyu 字标重影叫什么".into(),
            clipboard: None,
        });
        assert!(!lookup_hits.is_empty());
        assert_eq!(
            lookup_hits[0].primary_action.id,
            format!("{ACTION_ID_LOOKUP}:字标重影叫什么")
        );
    }

    #[test]
    fn gemini_v2_answer_and_clarify_parsing_and_guardrail() {
        let answer_json = json!({
            "kind": "answer",
            "term_zh": "套色偏移",
            "term_en": "Print Misregistration",
            "one_liner": "让两层相同的字形略微错开，模拟印刷油墨未对齐。",
            "ambiguity_note": "",
            "anchor_type": "visual",
            "visual_effect": "offset",
            "lens": [
                {"label": "呈现效果", "text": "底层朱橙色向右下错开"},
                {"label": "实现要点", "text": "保留硬边不要加模糊"}
            ],
            "confusable": "投影表现光照，套色偏移保留完整字形。",
            "next_terms": [
                {"relation": "对比", "term": "投影", "question": "换成普通投影有什么不同？"}
            ],
            "path": ["设计", "视觉设计", "印刷效果"],
            "tags": ["印刷风格", "字标"],
            "projects": ["克哩哩"]
        })
        .to_string();

        let parsed = parse_turn_result_json(&answer_json).unwrap();
        match parsed {
            LexiconTurnResult::Answer(a) => {
                assert_eq!(a.term_zh, "套色偏移");
                assert_eq!(a.anchor, LexiconAnchor::Visual { effect: VisualEffect::Offset });
                assert_eq!(a.path, ["设计", "视觉设计", "印刷效果"]);
                assert_eq!(a.lens.len(), 2);
                assert_eq!(a.next_terms.len(), 1);
            }
            _ => panic!("expected answer"),
        }

        let clarify_json = json!({
            "kind": "clarify",
            "clarify_question": "你在哪个场景遇到了这个说法？",
            "clarify_choices": [
                {"label": "设计效果", "question": "字标下面露出一层错开颜色叫什么？"}
            ]
        })
        .to_string();

        let parsed_clarify = parse_turn_result_json(&clarify_json).unwrap();
        match parsed_clarify {
            LexiconTurnResult::Clarify { question, choices } => {
                assert!(question.contains("场景"));
                assert_eq!(choices.len(), 1);
            }
            _ => panic!("expected clarify"),
        }

        let err = ask_with_gemini(&GeminiAskRequest {
            provider: LexiconProvider::Gemini,
            base_url: String::new(),
            api_key: "dummy".into(),
            model: "gemini-4-hydrogen".into(),
            proxy_url: None,
            question: "解释一下这个片段".into(),
            familiar_domains: String::new(),
            presets: vec![],
            prior_turns: vec![],
            refs: vec![LexiconRef {
                kind: RefItemKind::PastedText,
                label: "片段".into(),
                term: None,
                text: "sk-live-1234567890abcdef1234567890".into(),
                image_path: None,
                source_thread_id: None,
                source_turn_id: None,
            }],
        })
        .unwrap_err();
        assert!(err.contains("拦截"));
    }

    #[test]
    fn filter_refs_empty_suggests_max_two_unselected_and_search_supports_pinyin() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);

        for (name, en, path, tags, projects) in [
            ("套色偏移", "Print Misregistration", ["设计", "视觉设计", "印刷效果"], &["印刷风格"][..], &["克哩哩"][..]),
            ("光学校正", "Optical Sizing", ["设计", "UI设计", "图标"], &["图标设计"][..], &["克哩哩"][..]),
            ("点击率", "Click-through Rate", ["增长", "数据分析", "行为指标"], &["指标"][..], &["桌角"][..]),
            ("分账", "Split Payment", ["商业", "运营", "支付清算"], &["支付"][..], &["优易点"][..]),
            ("结算", "Settlement", ["商业", "运营", "支付清算"], &["支付"][..], &["优易点"][..]),
        ] {
            let ans = sample_answer(name, en, path, tags, projects);
            let turn = LexiconTurn {
                id: format!("turn.{name}"),
                q: format!("问关于 {name}"),
                model: "gemini-3.8-flash".into(),
                refs: vec![],
                result: Some(LexiconTurnResult::Answer(ans.clone())),
                tune: None,
                created_at_ms: 10,
            };
            handle.upsert_thread(LexiconThread {
                id: format!("th.{name}"),
                turns: vec![turn.clone()],
                updated_at_ms: 10,
            });
            handle.link_turn_to_archive(ArchiveLinkRequest {
                thread_id: format!("th.{name}"),
                turn,
                answer: ans.clone(),
                path: ans.path.clone(),
                tags: ans.tags.clone(),
                projects: ans.projects.clone(),
                note: String::new(),
            });
        }

        let archived = handle.list_archived();
        let threads = handle.list_threads();

        // 空搜且草稿提到「克哩哩」→ 最多 2 条相关术语，不预选
        let out_related = filter_refs("", "克哩哩的封面怎么调？", None, RefScope::All, &archived, &threads);
        assert!(out_related.query_empty);
        assert_eq!(out_related.suggest_heading, Some("相关术语"));
        assert!(!out_related.show_scope_tabs);
        assert_eq!(out_related.items.len(), 2);
        assert_eq!(out_related.initial_cursor, None);

        // 空搜且草稿无关 → 最多 2 条最近问答，不预选
        let out_recent = filter_refs("", "无关问题", None, RefScope::All, &archived, &threads);
        assert_eq!(out_recent.suggest_heading, Some("最近问答"));
        assert_eq!(out_recent.items.len(), 2);
        assert_eq!(out_recent.initial_cursor, None);

        // 拼音简拼搜索 `tspy` → 命中「套色偏移」并展开、预选第 0 条
        let out_py = filter_refs("tspy", "", None, RefScope::Terms, &archived, &threads);
        assert!(!out_py.query_empty);
        assert!(out_py.show_scope_tabs);
        assert_eq!(out_py.initial_cursor, Some(0));
        assert_eq!(out_py.items[0].item.label, "套色偏移");
    }

    #[test]
    fn mention_mid_sentence_splice_and_scrollbar_visibility_guards() {
        // 句中插入 `@tspy` 并保留前后文字
        let text = "看看 @tspy 怎么调更好";
        let cursor = "看看 @tspy".len();
        let m = detect_mention(text, cursor).expect("should detect mid-sentence mention");
        assert_eq!(m.query, "tspy");
        let (after, new_cursor) = apply_mention_removal(text, &m);
        assert_eq!(after, "看看  怎么调更好");
        assert_eq!(new_cursor, "看看 ".len());

        // URL 中的 `/` 不误触发
        assert!(detect_mention("打开 https://example.com/test", "打开 https://example.com/test".len()).is_none());
        // 邮箱中的 `@` 不误触发
        assert!(detect_mention("联系 a@b", "联系 a@b".len()).is_none());

        // 4 条以内（128px）不溢出，不显示滚动条
        assert!(compute_scrollbar_metrics(4, REF_ROW_HEIGHT, REF_LIST_MAX_HEIGHT, 0.0).is_none());
        // 6 条（192px > 128px）溢出，显示滚动条：16px 热区，平时 4px，激活 10px
        let metrics = compute_scrollbar_metrics(6, REF_ROW_HEIGHT, REF_LIST_MAX_HEIGHT, 0.0).unwrap();
        assert_eq!(metrics.hit_width, 16.0);
        assert_eq!(metrics.idle_thumb_width, 4.0);
        assert_eq!(metrics.active_thumb_width, 10.0);
        assert!(metrics.thumb_height >= REF_SCROLLBAR_MIN_THUMB);

        // 滚出可见区的选项不可回车误引
        assert!(is_ref_row_visible(0, REF_ROW_HEIGHT, 0.0, REF_LIST_MAX_HEIGHT));
        assert!(!is_ref_row_visible(0, REF_ROW_HEIGHT, 40.0, REF_LIST_MAX_HEIGHT));
        assert!(is_ref_row_visible(2, REF_ROW_HEIGHT, 40.0, REF_LIST_MAX_HEIGHT));
        // 滚动后 cursor=None 时向下选可见区首项（索引 2，64..96 在 40..168 内；索引 1 32..64 顶部超出）
        assert_eq!(
            step_ref_cursor(None, true, 6, REF_ROW_HEIGHT, 40.0, REF_LIST_MAX_HEIGHT),
            Some(2)
        );
        // 拖动滑块回到顶部与底部边界
        assert_eq!(scroll_top_from_thumb_y(metrics, 0.0), 0.0);
        let at_bottom = scroll_top_from_thumb_y(metrics, 500.0);
        assert!((at_bottom - metrics.max_scroll).abs() < 0.01);
        // nearest 滚动最小偏移确保目标行可见
        assert_eq!(scroll_top_for_nearest(5, 6, REF_ROW_HEIGHT, 0.0, REF_LIST_MAX_HEIGHT), 64.0);
        assert_eq!(scroll_top_for_nearest(1, 6, REF_ROW_HEIGHT, 64.0, REF_LIST_MAX_HEIGHT), 32.0);
    }

    #[test]
    fn nested_prototype_json_and_multimodal_image_ref_work() {
        let nested_ledger = json!({
            "kind": "answer",
            "term_zh": "点击率",
            "term_en": "Click-through Rate",
            "one_liner": "看过图解的人里点击复制给 AI 的占比。",
            "ambiguity_note": null,
            "anchor": {
                "type": "ledger",
                "example": true,
                "unit": "人",
                "total": 120,
                "parts": [
                    {"label": "点击", "value": 36},
                    {"label": "未点击", "value": 84}
                ]
            },
            "lens": [
                {"label": "计算口径", "text": "36 ÷ 120 = 30%，按访客去重。"},
                {"label": "指标陷阱", "text": "同一个人连点三次只算一个点击访客。"}
            ],
            "confusable": "点击只代表有意愿，写入剪贴板才算复制成功。",
            "next_terms": [
                {"relation": "验证", "term": "事件埋点", "question": "怎么知道用户真的复制成功了？"}
            ],
            "path": ["增长", "数据分析", "行为指标"],
            "tags": ["指标", "复制给AI"],
            "projects": ["克哩哩"]
        })
        .to_string();

        let parsed = parse_turn_result_json(&nested_ledger).unwrap();
        let ans = parsed.as_answer().expect("should parse nested ledger answer");
        assert_eq!(ans.term_zh, "点击率");
        match &ans.anchor {
            LexiconAnchor::Ledger {
                example,
                unit,
                total,
                parts,
            } => {
                assert!(*example);
                assert_eq!(unit, "人");
                assert_eq!(*total, 120.0);
                assert_eq!(parts.len(), 2);
            }
            _ => panic!("expected ledger anchor"),
        }

        assert!(LexiconRef::from_local_image(std::path::Path::new("/tmp/a.png")).is_some());
        assert!(LexiconRef::from_local_image(std::path::Path::new("/tmp/b.JPG")).is_some());
        assert!(LexiconRef::from_local_image(std::path::Path::new("/tmp/c.txt")).is_none());

        let body = build_chat_completions_request_body(
            "gemini-4-hydrogen",
            "sys",
            "这是什么效果？",
            &[("image/png".into(), "iVBORw0KGgo=".into())],
            true,
        );
        assert_eq!(body["model"], "gemini-4-hydrogen");
        assert_eq!(body["response_format"]["type"], "json_object");
        let messages = body["messages"].as_array().expect("messages array");
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0]["role"], "system");
        assert_eq!(messages[1]["role"], "user");
        let content_arr = messages[1]["content"].as_array().expect("multimodal array content");
        assert_eq!(content_arr.len(), 2);
        assert_eq!(content_arr[0]["type"], "text");
        assert_eq!(content_arr[0]["text"], "这是什么效果？");
        assert_eq!(content_arr[1]["type"], "image_url");
        assert_eq!(
            content_arr[1]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
    }

    #[test]
    fn provider_urls_models_request_bodies_and_fallback_work() {
        assert_eq!(LexiconProvider::parse("deepseek"), LexiconProvider::DeepSeek);
        assert_eq!(LexiconProvider::parse("CUSTOM"), LexiconProvider::Custom);
        assert_eq!(LexiconProvider::parse("other"), LexiconProvider::Gemini);
        assert!(LexiconProvider::Gemini.supports_vision());
        assert!(LexiconProvider::Custom.supports_vision());
        assert!(!LexiconProvider::DeepSeek.supports_vision());

        assert_eq!(
            resolve_chat_completions_url(LexiconProvider::Gemini, "").unwrap(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url(LexiconProvider::DeepSeek, "").unwrap(),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url(
                LexiconProvider::DeepSeek,
                "https://proxy.example.com/v1///"
            )
            .unwrap(),
            "https://proxy.example.com/v1/chat/completions"
        );
        assert_eq!(
            resolve_chat_completions_url(
                LexiconProvider::Custom,
                "https://openrouter.ai/api/v1/chat/completions/"
            )
            .unwrap(),
            "https://openrouter.ai/api/v1/chat/completions"
        );
        assert!(resolve_chat_completions_url(LexiconProvider::Custom, "  ").is_err());
        assert!(resolve_chat_completions_url(LexiconProvider::Custom, "ftp://bad.host").is_err());

        assert_eq!(
            curated_models_for_provider(LexiconProvider::Gemini, ""),
            vec![
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
            ]
        );
        assert_eq!(
            curated_models_for_provider(LexiconProvider::DeepSeek, ""),
            vec!["deepseek-chat", "deepseek-reasoner"]
        );
        assert_eq!(
            curated_models_for_provider(LexiconProvider::Custom, "qwen-max"),
            vec!["qwen-max"]
        );
        assert!(curated_models_for_provider(LexiconProvider::Custom, "").is_empty());

        let text_body = build_chat_completions_request_body(
            "deepseek-chat",
            "sys",
            "什么是冷启动",
            &[],
            true,
        );
        assert_eq!(text_body["messages"][1]["content"], "什么是冷启动");
        assert_eq!(text_body["response_format"]["type"], "json_object");

        let no_rf_body = build_chat_completions_request_body(
            "custom-model",
            "sys",
            "什么是冷启动",
            &[],
            false,
        );
        assert!(no_rf_body.get("response_format").is_none());

        assert!(should_retry_without_response_format(
            400,
            r#"{"error":{"message":"Unsupported parameter: response_format"}}"#
        ));
        assert!(should_retry_without_response_format(
            422,
            r#"{"error":{"message":"json_object is not supported"}}"#
        ));
        assert!(!should_retry_without_response_format(
            401,
            r#"{"error":{"message":"response_format"}}"#
        ));
        assert!(!should_retry_without_response_format(
            400,
            r#"{"error":{"message":"invalid model"}}"#
        ));

        let sys = build_system_instruction("", &[]);
        assert!(sys.contains("kind"));
        assert!(sys.contains("clarify_question"));
        assert!(sys.contains("anchor"));
    }

    #[test]
    fn openai_response_extraction_and_deepseek_vision_guard_work() {
        let str_resp = json!({
            "choices": [{
                "message": {
                    "role": "assistant",
                    "content": "{\"kind\":\"answer\",\"term_zh\":\"灰度发布\"}"
                }
            }]
        });
        assert_eq!(
            extract_chat_completion_text(&str_resp).unwrap(),
            "{\"kind\":\"answer\",\"term_zh\":\"灰度发布\"}"
        );

        let parts_resp = json!({
            "choices": [{
                "message": {
                    "content": [
                        {"type": "text", "text": "{\"kind\":\"clarify\","},
                        {"type": "text", "text": "\"clarify_question\":\"哪个领域？\"}"}
                    ]
                }
            }]
        });
        assert_eq!(
            extract_chat_completion_text(&parts_resp).unwrap(),
            "{\"kind\":\"clarify\",\"clarify_question\":\"哪个领域？\"}"
        );

        let err_resp = json!({
            "error": {"message": "Rate limit exceeded"}
        });
        let err = extract_chat_completion_text(&err_resp).unwrap_err();
        assert!(err.contains("Rate limit exceeded"));

        let vision_err = ask_with_gemini(&GeminiAskRequest {
            provider: LexiconProvider::DeepSeek,
            base_url: String::new(),
            api_key: "ds-key".into(),
            model: String::new(),
            proxy_url: None,
            question: "这张图是什么效果？".into(),
            familiar_domains: String::new(),
            presets: vec![],
            prior_turns: vec![],
            refs: vec![LexiconRef {
                kind: RefItemKind::LocalImage,
                label: "demo.png".into(),
                term: None,
                text: String::new(),
                image_path: Some("/tmp/demo.png".into()),
                source_thread_id: None,
                source_turn_id: None,
            }],
        })
        .unwrap_err();
        assert!(vision_err.contains("不支持图片"));
    }

    #[test]
    fn provider_key_resolution_fallback_order_works() {
        use std::collections::HashMap;

        let mut secrets: HashMap<&str, &str> = HashMap::new();
        let mut envs: HashMap<&str, &str> = HashMap::new();
        envs.insert("GEMINI_API_KEY", "env-gemini");
        envs.insert("DEEPSEEK_API_KEY", "env-ds");
        envs.insert("LEXICON_API_KEY", "env-lex");

        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::Gemini,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("env-gemini".into(), GeminiKeySource::EnvVar))
        );

        secrets.insert(SECRET_ACCOUNT_GEMINI_KEY, "legacy-gemini-key");
        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::Gemini,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("legacy-gemini-key".into(), GeminiKeySource::Keychain))
        );

        secrets.insert("lexicon.api_key.gemini", "scoped-gemini-key");
        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::Gemini,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("scoped-gemini-key".into(), GeminiKeySource::Keychain))
        );

        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::DeepSeek,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("env-ds".into(), GeminiKeySource::EnvVar))
        );

        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::Custom,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("env-lex".into(), GeminiKeySource::EnvVar))
        );
        envs.insert("OPENAI_API_KEY", "env-openai");
        assert_eq!(
            resolve_provider_api_key_with(
                LexiconProvider::Custom,
                |k| secrets.get(k).map(|s| (*s).to_string()),
                |k| envs.get(k).map(|s| (*s).to_string()),
            ),
            Some(("env-openai".into(), GeminiKeySource::EnvVar))
        );
    }

    #[test]
    fn resolve_models_url_and_parse_models_list_work() {
        assert_eq!(
            resolve_models_url(LexiconProvider::Gemini, "").unwrap(),
            "https://generativelanguage.googleapis.com/v1beta/openai/models"
        );
        assert_eq!(
            resolve_models_url(LexiconProvider::DeepSeek, "").unwrap(),
            "https://api.deepseek.com/v1/models"
        );
        assert_eq!(
            resolve_models_url(
                LexiconProvider::Custom,
                "https://openrouter.ai/api/v1/chat/completions/"
            )
            .unwrap(),
            "https://openrouter.ai/api/v1/models"
        );
        assert_eq!(
            resolve_models_url(
                LexiconProvider::Custom,
                "https://proxy.example.com/v1/models///"
            )
            .unwrap(),
            "https://proxy.example.com/v1/models"
        );
        assert!(resolve_models_url(LexiconProvider::Custom, "  ").is_err());
        assert!(resolve_models_url(LexiconProvider::Custom, "ftp://bad.host").is_err());

        assert!(is_supported_chat_model_id("gemini-4-hydrogen"));
        assert!(is_supported_chat_model_id("deepseek-reasoner"));
        assert!(!is_supported_chat_model_id("   "));
        for excluded in [
            "gemini-embedding-001",
            "gemini-2.5-flash-tts",
            "gemini-live-2.5-flash",
            "gemini-2.5-flash-image",
            "imagen-4.0-generate-001",
            "veo-3.0-generate-preview",
            "lyria-realtime-exp",
            "gemini-transcribe-live-1",
            "aqa",
            "whisper-1",
            "dall-e-3",
            "omni-moderation-latest",
            "bge-rerank-v2",
            "gemini-omni-1.2-flash",
            "nano-banana-pro",
            "gemini-robotics-er-1.5",
            "gemini-2.5-flash-native-audio-latest",
            "gemini-2.5-computer-use-preview-10-2025",
            "deep-research-preview-04-2026",
            "antigravity-preview-09-2026",
            "genie-4",
            "gemini-decision-1",
            "gemini-flash-latest",
            "gemini-3.1-pro-preview-customtools",
        ] {
            assert!(
                !is_supported_chat_model_id(excluded),
                "expected {excluded} to be filtered out"
            );
        }

        let resp = json!({
            "data": [
                {"id": "models/gemini-4-hydrogen"},
                {"id": "models/gemini-embedding-001"},
                {"id": "models/gemini-4-neon"},
                {"id": "gemini-4-hydrogen"},
                {"id": "MODELS/gemini-3.8-flash"},
                {"id": "imagen-4.0-generate-001"},
                {"id": "veo-3.0"},
                {"id": "  "}
            ]
        });
        assert_eq!(
            parse_models_list_json(&resp).unwrap(),
            vec!["gemini-4-hydrogen", "gemini-4-neon", "gemini-3.8-flash"]
        );

        let gemini_noisy_resp = json!({
            "data": [
                {"id": "models/gemini-2.5-flash"},
                {"id": "models/gemini-2.5-pro"},
                {"id": "models/gemini-3.5-flash-lite"},
                {"id": "models/gemma-4-31b-it"},
                {"id": "models/gemini-flash-latest"},
                {"id": "models/gemini-helium"},
                {"id": "models/gemini-4-helium"},
                {"id": "models/deep-research-preview-04-2026"},
                {"id": "models/antigravity-preview-09-2026"},
                {"id": "models/gemini-2.5-flash-native-audio-latest"},
                {"id": "models/genie-4"},
                {"id": "models/gemini-decision-1"},
                {"id": "models/gemini-2.5-computer-use-preview-10-2025"},
                {"id": "models/gemini-4-ultra-preview"},
                {"id": "models/gemini-5.0-flash-exp"},
                {"id": "models/gemini-4-hydrogen"},
                {"id": "models/gemini-4-neon"},
                {"id": "models/gemini-4-argon"},
                {"id": "models/gemini-4-carbon"},
                {"id": "models/gemini-3.8-flash"},
                {"id": "models/gemini-5-pro"},
                {"id": "models/gemini-5.1-flash"}
            ]
        });
        assert_eq!(
            parse_models_list_json_for_provider(LexiconProvider::Gemini, &gemini_noisy_resp)
                .unwrap(),
            vec![
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
                "gemini-5-pro",
                "gemini-5.1-flash",
            ]
        );

        let deepseek_resp = json!({
            "data": [
                {"id": "deepseek-chat"},
                {"id": "deepseek-reasoner"},
                {"id": "qwen-max"},
                {"id": "deepseek-embedding-v1"}
            ]
        });
        assert_eq!(
            parse_models_list_json_for_provider(LexiconProvider::DeepSeek, &deepseek_resp).unwrap(),
            vec!["deepseek-chat", "deepseek-reasoner"]
        );
        assert!(is_supported_model_for_provider(
            LexiconProvider::Custom,
            "qwen-max"
        ));
        assert!(!is_supported_model_for_provider(
            LexiconProvider::DeepSeek,
            "qwen-max"
        ));

        let err_resp = json!({
            "error": {"message": "Invalid API key"}
        });
        let err = parse_models_list_json(&err_resp).unwrap_err();
        assert!(err.contains("Invalid API key"));

        let missing_key_err =
            fetch_provider_models(LexiconProvider::Gemini, "", "   ", None).unwrap_err();
        assert!(missing_key_err.contains("API Key"));
    }

    #[test]
    fn effective_provider_model_views_follow_defaults_and_overrides() {
        use nookim_kernel::LexiconProviderModelsConfig;

        assert_eq!(LexiconProvider::Gemini.default_model(), "gemini-4-hydrogen");
        assert_eq!(
            effective_provider_enabled_models(LexiconProvider::Gemini, None),
            vec![
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
            ]
        );
        assert_eq!(
            effective_provider_default_model(LexiconProvider::Gemini, None),
            "gemini-4-hydrogen"
        );
        let default_catalog = effective_provider_catalog(LexiconProvider::Gemini, None);
        assert_eq!(
            default_catalog,
            vec![
                "gemini-4-hydrogen",
                "gemini-4-neon",
                "gemini-4-argon",
                "gemini-4-carbon",
                "gemini-3.8-flash",
            ]
        );

        let custom_cfg = LexiconProviderModelsConfig {
            default_model: "  ".into(),
            enabled_models: vec![
                " gemini-3.8-flash ".into(),
                "".into(),
                "gemini-4-argon".into(),
                "gemini-3.8-flash".into(),
            ],
            catalog_models: vec!["gemini-4-ultra-preview".into(), "gemini-4-hydrogen".into()],
        };
        assert_eq!(
            effective_provider_enabled_models(LexiconProvider::Gemini, Some(&custom_cfg)),
            vec!["gemini-3.8-flash", "gemini-4-argon"]
        );
        assert_eq!(
            effective_provider_default_model(LexiconProvider::Gemini, Some(&custom_cfg)),
            "gemini-3.8-flash"
        );
        let merged_catalog =
            effective_provider_catalog(LexiconProvider::Gemini, Some(&custom_cfg));
        assert_eq!(merged_catalog.len(), 6);
        assert_eq!(merged_catalog.last().unwrap(), "gemini-4-ultra-preview");

        let explicit_default_cfg = LexiconProviderModelsConfig {
            default_model: "  qwen-max  ".into(),
            enabled_models: vec![],
            catalog_models: vec!["qwen-plus".into()],
        };
        assert_eq!(
            effective_provider_default_model(
                LexiconProvider::Custom,
                Some(&explicit_default_cfg)
            ),
            "qwen-max"
        );
        assert_eq!(
            effective_provider_catalog(LexiconProvider::Custom, Some(&explicit_default_cfg)),
            vec!["qwen-plus", "qwen-max"]
        );
        assert!(
            effective_provider_enabled_models(
                LexiconProvider::Custom,
                Some(&explicit_default_cfg)
            )
            .is_empty()
        );
    }

    #[test]
    fn duplicate_term_matching_hits_across_zh_variants_en_phrases_and_acronyms() {
        // 中文括号后缀、空格与连字符差异
        assert!(terms_match_identity(
            "累积布局偏移",
            "",
            "累积布局偏移（CLS）",
            ""
        ));
        assert!(terms_match_identity("A/B 测试", "", "A/B测试", ""));

        // 中文译法略有差异，但英文全称或缩写（CLS）一致时命中同一词条
        assert!(terms_match_identity(
            "累积布局偏移",
            "CLS",
            "累计布局偏移",
            "Cumulative Layout Shift (CLS)"
        ));
        assert!(terms_match_identity(
            "眉题",
            "Eyebrow Heading",
            "眉标",
            "Eyebrow Heading"
        ));
        assert!(terms_match_identity(
            "树摇",
            "Tree-shaking",
            "摇树优化",
            "Tree Shaking"
        ));

        // 2 字母缩写仅在整个英文词本身为该缩写时匹配，避免括号内短缩写误碰
        assert!(terms_match_identity("用户界面", "UI", "界面", "ui"));
        assert!(!terms_match_identity(
            "最低保底",
            "Minimum Guarantee (MG)",
            "毛利目标",
            "Margin Goal (MG)"
        ));
        assert!(!terms_match_identity(
            "防抖",
            "Debounce",
            "节流",
            "Throttle"
        ));

        // 词库存储层：新回答命中已归档词条时直接识别并静默挂载原问答，不重复建条、不覆盖用户备注
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let handle = LexiconHandle::new(storage);
        let ans1 = sample_answer(
            "累积布局偏移",
            "CLS",
            ["技术", "前端", "状态管理"],
            &["性能"],
            &["桌角"],
        );
        let turn1 = LexiconTurn {
            id: "turn.1".into(),
            q: "按钮突然跳开叫什么".into(),
            model: "gemini-4-hydrogen".into(),
            refs: vec![],
            result: Some(LexiconTurnResult::Answer(ans1.clone())),
            tune: None,
            created_at_ms: 1,
        };
        handle.link_turn_to_archive(ArchiveLinkRequest {
            thread_id: "th.1".into(),
            turn: turn1,
            answer: ans1,
            path: ["技术".into(), "前端".into(), "状态管理".into()],
            tags: vec!["性能".into()],
            projects: vec!["桌角".into()],
            note: "我的自定义备注".into(),
        });

        let ans2 = sample_answer(
            "累计布局偏移",
            "Cumulative Layout Shift (CLS)",
            ["技术", "前端", "状态管理"],
            &["体验"],
            &[],
        );
        let turn2 = LexiconTurn {
            id: "turn.2".into(),
            q: "新对话里又遇到了页面跳动".into(),
            model: "gemini-4-hydrogen".into(),
            refs: vec![],
            result: Some(LexiconTurnResult::Answer(ans2.clone())),
            tune: None,
            created_at_ms: 2,
        };

        let hit = handle
            .find_matching_archived(&ans2.term_zh, &ans2.term_en)
            .expect("should hit existing CLS record");
        assert_eq!(hit.term_zh, "累积布局偏移");

        let attached = handle
            .attach_turn_if_archived("th.2", &turn2, &ans2)
            .expect("should attach turn to existing record");
        assert_eq!(handle.count(), 1);
        assert_eq!(attached.term_zh, "累积布局偏移");
        assert_eq!(attached.note, "我的自定义备注");
        assert_eq!(attached.linked_turns.len(), 2);
    }
}
