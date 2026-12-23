use std::collections::HashSet;
use std::ops::Range;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, Bounds, Context, InteractiveElement, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    ParentElement, PathPromptOptions, Pixels, Rgba, ScrollEvent, ScrollHandle, SharedString,
    StatefulInteractiveElement, Styled, StyledImage, Window, anchored, bounce, canvas, deferred,
    div, ease_in_out, ease_out_quint, img, point, prelude::FluentBuilder, px, relative, rgba, svg,
};
use mod_lexicon::{
    ArchiveLinkRequest, ArchivedTerm, GeminiAskRequest, LexiconAnchor, LexiconAnswer,
    LexiconProvider, LexiconRef, LexiconThread, LexiconTurn, LexiconTurnResult, MentionToken,
    REF_LIST_MAX_HEIGHT, REF_ROW_HEIGHT, REF_SCROLLBAR_ACTIVE_WIDTH, REF_SCROLLBAR_HIT_WIDTH,
    REF_SCROLLBAR_IDLE_WIDTH, RefCandidate, RefItemKind, RefScope, VisualEffect,
    apply_mention_removal, archived_matches_filter_query, ask_with_gemini, category_names,
    compute_scrollbar_metrics, detect_mention, domain_names, effective_provider_default_model,
    effective_provider_enabled_models, filter_refs, format_number, is_ref_row_visible,
    resolve_provider_api_key, scroll_top_for_nearest, scroll_top_from_thumb_y, step_ref_cursor,
    subcategory_names, terms_match_identity,
};
use nookim_kernel::default_lexicon_presets;

use crate::theme::{NookimTheme, ThemeMode};
use crate::window::{ActiveView, NookimWindow, SettingsTab};

#[derive(Debug, Clone, Default)]
pub(crate) struct LexTextField {
    pub(crate) text: String,
    pub(crate) cursor: usize,
    pub(crate) marked_range: Option<Range<usize>>,
}

impl LexTextField {
    pub(crate) fn from_str(s: &str) -> Self {
        Self {
            text: s.to_string(),
            cursor: s.len(),
            marked_range: None,
        }
    }

    pub(crate) fn set_text(&mut self, s: String) {
        self.cursor = s.len();
        self.text = s;
        self.marked_range = None;
    }

    pub(crate) fn clear(&mut self) {
        self.text.clear();
        self.cursor = 0;
        self.marked_range = None;
    }

    pub(crate) fn clamp_cursor(&mut self) {
        if self.cursor > self.text.len() {
            self.cursor = self.text.len();
        }
        while self.cursor > 0 && !self.text.is_char_boundary(self.cursor) {
            self.cursor -= 1;
        }
    }

    pub(crate) fn text_for_utf16_range(
        &self,
        range_utf16: Range<usize>,
    ) -> (Range<usize>, String) {
        let s = utf16_to_utf8(&self.text, range_utf16.start);
        let e = utf16_to_utf8(&self.text, range_utf16.end);
        let lo = s.min(e);
        let hi = s.max(e);
        (
            utf8_to_utf16(&self.text, lo)..utf8_to_utf16(&self.text, hi),
            self.text[lo..hi].to_string(),
        )
    }

    pub(crate) fn selected_utf16(&self) -> Range<usize> {
        let pos = utf8_to_utf16(&self.text, self.cursor.min(self.text.len()));
        pos..pos
    }

    pub(crate) fn marked_utf16(&self) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| {
            let s = utf8_to_utf16(&self.text, r.start.min(self.text.len()));
            let e = utf8_to_utf16(&self.text, r.end.min(self.text.len()));
            s..e
        })
    }

    pub(crate) fn replace_text(&mut self, range_utf16: Option<Range<usize>>, replacement: &str) {
        self.clamp_cursor();
        let target = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&self.text, r.start);
                let e = utf16_to_utf8(&self.text, r.end);
                s.min(e)..s.max(e)
            }
            None => self
                .marked_range
                .clone()
                .unwrap_or(self.cursor..self.cursor),
        };
        let lo = target.start.min(self.text.len());
        let hi = target.end.min(self.text.len()).max(lo);
        self.text.replace_range(lo..hi, replacement);
        self.cursor = lo + replacement.len();
        self.marked_range = None;
    }

    pub(crate) fn replace_and_mark(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
    ) {
        self.clamp_cursor();
        let target = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&self.text, r.start);
                let e = utf16_to_utf8(&self.text, r.end);
                s.min(e)..s.max(e)
            }
            None => self
                .marked_range
                .clone()
                .unwrap_or(self.cursor..self.cursor),
        };
        let lo = target.start.min(self.text.len());
        let hi = target.end.min(self.text.len()).max(lo);
        self.text.replace_range(lo..hi, new_text);
        if new_text.is_empty() {
            self.marked_range = None;
            self.cursor = lo;
        } else {
            self.marked_range = Some(lo..(lo + new_text.len()));
            self.cursor = lo + new_text.len();
        }
    }

    pub(crate) fn backspace(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor == 0 {
            return false;
        }
        let prev = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        self.text.replace_range(prev..self.cursor, "");
        self.cursor = prev;
        self.marked_range = None;
        true
    }

    pub(crate) fn delete_forward(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor >= self.text.len() {
            return false;
        }
        let next = self.text[self.cursor..]
            .chars()
            .next()
            .map(|ch| self.cursor + ch.len_utf8())
            .unwrap_or(self.text.len());
        self.text.replace_range(self.cursor..next, "");
        self.marked_range = None;
        true
    }

    pub(crate) fn move_left(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor == 0 {
            return false;
        }
        self.cursor = self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map(|(idx, _)| idx)
            .unwrap_or(0);
        true
    }

    pub(crate) fn move_right(&mut self) -> bool {
        self.clamp_cursor();
        if self.cursor >= self.text.len() {
            return false;
        }
        if let Some(ch) = self.text[self.cursor..].chars().next() {
            self.cursor += ch.len_utf8();
            return true;
        }
        false
    }

    pub(crate) fn move_home(&mut self) {
        self.cursor = 0;
    }

    pub(crate) fn move_end(&mut self) {
        self.cursor = self.text.len();
    }

    pub(crate) fn split_for_render(&self) -> (String, Option<String>, String) {
        let len = self.text.len();
        if let Some(r) = &self.marked_range {
            let s = r.start.min(len);
            let e = r.end.min(len).max(s);
            (
                self.text[..s].to_string(),
                Some(self.text[s..e].to_string()),
                self.text[e..].to_string(),
            )
        } else {
            let cur = self.cursor.min(len);
            (self.text[..cur].to_string(), None, self.text[cur..].to_string())
        }
    }
}

fn utf16_to_utf8(text: &str, utf16_offset: usize) -> usize {
    let mut u16_count = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        if u16_count >= utf16_offset {
            return byte_idx;
        }
        u16_count += ch.len_utf16();
    }
    text.len()
}

fn utf8_to_utf16(text: &str, utf8_offset: usize) -> usize {
    let clamped = utf8_offset.min(text.len());
    text[..clamped].encode_utf16().count()
}

fn build_wrapped_text_and_highlights(
    before: &str,
    marked: Option<&str>,
    after: &str,
    show_caret: bool,
    caret_visible: bool,
    accent: Rgba,
) -> (String, Vec<(std::ops::Range<usize>, gpui::HighlightStyle)>) {
    const CARET_GLYPH: &str = "▏";
    let mk_non_empty = marked.filter(|m| !m.is_empty());
    let cap = before.len()
        + mk_non_empty.map_or(0, str::len)
        + if show_caret { CARET_GLYPH.len() } else { 0 }
        + after.len();
    let mut combined = String::with_capacity(cap);
    let mut highlights = Vec::with_capacity(2);
    let accent_hsla: gpui::Hsla = accent.into();
    let caret_color = if caret_visible {
        accent_hsla
    } else {
        gpui::Hsla {
            a: 0.0,
            ..accent_hsla
        }
    };

    combined.push_str(before);
    if let Some(mk) = mk_non_empty {
        let start = combined.len();
        combined.push_str(mk);
        let end = combined.len();
        highlights.push((
            start..end,
            gpui::HighlightStyle {
                color: Some(accent_hsla),
                underline: Some(gpui::UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(accent_hsla),
                    wavy: false,
                }),
                ..Default::default()
            },
        ));
    }
    if show_caret {
        let start = combined.len();
        combined.push_str(CARET_GLYPH);
        let end = combined.len();
        highlights.push((
            start..end,
            gpui::HighlightStyle {
                color: Some(caret_color),
                ..Default::default()
            },
        ));
    }
    combined.push_str(after);
    (combined, highlights)
}

fn render_lexicon_wrapped_text(
    before: &str,
    marked: Option<&str>,
    after: &str,
    show_caret: bool,
    caret_visible: bool,
    text_color: Rgba,
    accent: Rgba,
    text_size: f32,
    line_height: f32,
) -> AnyElement {
    let (combined, highlights) = build_wrapped_text_and_highlights(
        before,
        marked,
        after,
        show_caret,
        caret_visible,
        accent,
    );
    div()
        .w_full()
        .min_w(px(0.0))
        .whitespace_normal()
        .text_size(px(text_size))
        .line_height(px(line_height))
        .text_color(text_color)
        .child(gpui::StyledText::new(combined).with_highlights(highlights))
        .into_any_element()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LexiconPage {
    Home,
    Chat,
    Archive,
    Detail,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ArchiveModalField {
    Note,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LexiconInputTarget {
    Question,
    RefSearch,
    RefPaste,
    LibrarySearch,
    ArchiveModal(ArchiveModalField),
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FacetDropdown {
    Tags,
    Projects,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SliderTarget {
    ChatTurn {
        thread_id: String,
        turn_id: String,
        effect: VisualEffect,
    },
    DetailTerm {
        term_zh: String,
        effect: VisualEffect,
    },
}

#[derive(Debug, Clone)]
pub(crate) enum LexiconModal {
    ArchiveLink {
        term_zh: String,
        existing_turn_count: usize,
        is_edit_only: bool,
        thread_id: Option<String>,
        turn: Option<LexiconTurn>,
        answer: Option<LexiconAnswer>,
        path: [String; 3],
        open_level: Option<usize>,
        tags: LexTextField,
        projects: LexTextField,
        note: LexTextField,
    },
    RemoveConfirm {
        term_zh: String,
    },
    Citation(LexiconRef),
}

#[derive(Clone)]
pub(crate) struct LexiconViewState {
    pub(crate) page: LexiconPage,
    pub(crate) return_page: LexiconPage,
    pub(crate) active_thread: Option<LexiconThread>,
    pub(crate) expanded_past_turns: HashSet<String>,
    pub(crate) expanded_term_details: HashSet<String>,
    pub(crate) fresh_reveal_turn_id: Option<String>,
    pub(crate) fresh_reveal_epoch: u64,
    pub(crate) just_linked_card: Option<(usize, u64)>,
    pub(crate) link_anim_epoch: u64,
    pub(crate) origin_term: Option<String>,
    pub(crate) selected_model: String,
    pub(crate) model_menu_open: bool,
    pub(crate) busy: bool,
    pub(crate) ask_gen: u64,
    pub(crate) last_error: Option<String>,
    pub(crate) pending_backup: Option<(String, Vec<LexiconRef>)>,
    pub(crate) question: LexTextField,
    pub(crate) refs: Vec<LexiconRef>,
    pub(crate) ref_preview_index: Option<usize>,
    pub(crate) ref_hover_index: Option<usize>,
    pub(crate) ref_picker_open: bool,
    pub(crate) ref_paste_mode: bool,
    pub(crate) ref_search: LexTextField,
    pub(crate) ref_paste: LexTextField,
    pub(crate) ref_mention: Option<MentionToken>,
    pub(crate) ref_scope: RefScope,
    pub(crate) ref_picks: Vec<RefCandidate>,
    pub(crate) ref_suggest_heading: Option<&'static str>,
    pub(crate) ref_show_scope_tabs: bool,
    pub(crate) ref_cursor: Option<usize>,
    pub(crate) ref_scroll_top: f32,
    pub(crate) ref_scrollbar_hovered: bool,
    pub(crate) ref_scrollbar_dragging: Option<(f32, f32)>,
    pub(crate) ref_track_bounds: Bounds<Pixels>,
    pub(crate) file_dialog_open: bool,
    pub(crate) slider_dragging: Option<(SliderTarget, Bounds<Pixels>)>,
    pub(crate) filter_path: Vec<String>,
    pub(crate) filter_index: bool,
    pub(crate) filter_tag: Option<String>,
    pub(crate) filter_project: Option<String>,
    pub(crate) filter_dropdown: Option<FacetDropdown>,
    pub(crate) archive_scroll_handle: ScrollHandle,
    pub(crate) saved_archive_scroll_y: Pixels,
    pub(crate) chat_scroll_handle: ScrollHandle,
    pub(crate) current_detail_term: Option<String>,
    pub(crate) modal: Option<LexiconModal>,
    pub(crate) input_target: LexiconInputTarget,
    pub(crate) pin_stay_open: bool,
}

impl Default for LexiconViewState {
    fn default() -> Self {
        Self {
            page: LexiconPage::Home,
            return_page: LexiconPage::Home,
            active_thread: None,
            expanded_past_turns: HashSet::new(),
            expanded_term_details: HashSet::new(),
            fresh_reveal_turn_id: None,
            fresh_reveal_epoch: 0,
            just_linked_card: None,
            link_anim_epoch: 0,
            origin_term: None,
            selected_model: String::new(),
            model_menu_open: false,
            busy: false,
            ask_gen: 0,
            last_error: None,
            pending_backup: None,
            question: LexTextField::default(),
            refs: Vec::new(),
            ref_preview_index: None,
            ref_hover_index: None,
            ref_picker_open: false,
            ref_paste_mode: false,
            ref_search: LexTextField::default(),
            ref_paste: LexTextField::default(),
            ref_mention: None,
            ref_scope: RefScope::All,
            ref_picks: Vec::new(),
            ref_suggest_heading: None,
            ref_show_scope_tabs: false,
            ref_cursor: None,
            ref_scroll_top: 0.0,
            ref_scrollbar_hovered: false,
            ref_scrollbar_dragging: None,
            ref_track_bounds: Bounds::default(),
            file_dialog_open: false,
            slider_dragging: None,
            filter_path: Vec::new(),
            filter_index: false,
            filter_tag: None,
            filter_project: None,
            filter_dropdown: None,
            archive_scroll_handle: ScrollHandle::new(),
            saved_archive_scroll_y: px(0.0),
            chat_scroll_handle: ScrollHandle::new(),
            current_detail_term: None,
            modal: None,
            input_target: LexiconInputTarget::Question,
            pin_stay_open: false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct LexPalette {
    #[cfg(test)]
    is_dark: bool,
    ink: Rgba,
    sub: Rgba,
    line: Rgba,
    well: Rgba,
    hover: Rgba,
    sel: Rgba,
    edge: Rgba,
    metal: Rgba,
    foot: Rgba,
    accent: Rgba,
    soft: Rgba,
    picker_bg: Rgba,
    thumb_idle: Rgba,
    thumb_active: Rgba,
    backdrop: Rgba,
    danger: Rgba,
}

impl LexPalette {
    fn from_theme(t: NookimTheme) -> Self {
        let is_dark = t.mode == ThemeMode::SmokedTitanium;
        if is_dark {
            Self {
                #[cfg(test)]
                is_dark: true,
                ink: t.text_primary,
                sub: t.text_muted,
                line: rgba(0xe2e8f01c),
                well: rgba(0x0f12165a),
                hover: rgba(0xebf0f814),
                sel: rgba(0xebf0f822),
                edge: rgba(0xebf0f845),
                metal: t.accent_metallic,
                foot: t.footer_bg,
                accent: rgba(0xd9f679ff),
                soft: rgba(0xd9f67920),
                picker_bg: rgba(0x252a32ff),
                thumb_idle: rgba(0xadb6c4b8),
                thumb_active: rgba(0xcbd5e1ff),
                backdrop: rgba(0x0f121678),
                danger: t.signal_err,
            }
        } else {
            Self {
                #[cfg(test)]
                is_dark: false,
                ink: t.text_primary,
                sub: t.text_muted,
                line: rgba(0x1e293b1a),
                well: rgba(0xffffffb8),
                hover: rgba(0x1e293b0f),
                sel: rgba(0xffffffea),
                edge: rgba(0x1e293b38),
                metal: t.accent_metallic,
                foot: t.footer_bg,
                accent: rgba(0x42620cff),
                soft: rgba(0x85a71e26),
                picker_bg: rgba(0xf4f6faff),
                thumb_idle: rgba(0x556070a8),
                thumb_active: rgba(0x334155ee),
                backdrop: rgba(0x0f12164a),
                danger: t.signal_err,
            }
        }
    }
}

fn domain_cover_style(name: &str) -> (Rgba, Rgba, &'static str) {
    match name {
        "设计" => (rgba(0xe2f584ff), rgba(0x202320ff), "icons/star.svg"),
        "产品" => (rgba(0xbfb9ffff), rgba(0x242042ff), "icons/layers.svg"),
        "商业" => (rgba(0xffb07eff), rgba(0x34221eff), "icons/split.svg"),
        "增长" => (rgba(0x9ce1c4ff), rgba(0x163730ff), "icons/trend.svg"),
        "技术" => (rgba(0x92bcfbff), rgba(0x142949ff), "icons/code.svg"),
        "AI" => (rgba(0xffb8d6ff), rgba(0x382537ff), "icons/sparkles.svg"),
        "内容创作" => (rgba(0xf5dfafff), rgba(0x332b23ff), "icons/film.svg"),
        _ => (rgba(0x484e59ff), rgba(0xf5f3e9ff), "icons/book.svg"),
    }
}

fn domain_stamp_style(domain: &str) -> (Rgba, &'static str) {
    match domain {
        "设计" => (rgba(0xf8b1d2ff), "icons/star.svg"),
        "增长" => (rgba(0xb1e6c6ff), "icons/trend.svg"),
        "技术" => (rgba(0xa4cffaff), "icons/code.svg"),
        "产品" => (rgba(0xfac69aff), "icons/layers.svg"),
        "AI" => (rgba(0xc6bcffff), "icons/sparkles.svg"),
        "商业" => (rgba(0xf4d997ff), "icons/split.svg"),
        "内容创作" => (rgba(0xefa5a1ff), "icons/film.svg"),
        _ => (rgba(0xd9f679ff), "icons/bookmark.svg"),
    }
}

fn stagger_ease_out(t: f32, start: f32, span: f32) -> f32 {
    let p = ((t - start) / span.max(0.001)).clamp(0.0, 1.0);
    1.0 - (1.0 - p).powi(4)
}

fn lerp_rgba(from: Rgba, to: Rgba, t: f32) -> Rgba {
    let k = t.clamp(0.0, 1.0);
    Rgba {
        r: from.r + (to.r - from.r) * k,
        g: from.g + (to.g - from.g) * k,
        b: from.b + (to.b - from.b) * k,
        a: from.a + (to.a - from.a) * k,
    }
}

fn split_csv_tokens(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in raw.split(['，', ',', '、', '\n']) {
        let clean = piece.trim().trim_start_matches('#').trim().to_string();
        if !clean.is_empty() && !out.iter().any(|x| x == &clean) {
            out.push(clean);
        }
    }
    out
}

impl NookimWindow {
    pub(crate) fn lexicon_active_provider(&self) -> LexiconProvider {
        self.runtime
            .config
            .lock()
            .map(|c| LexiconProvider::parse(&c.shared.lexicon_provider))
            .unwrap_or_default()
    }

    pub(crate) fn lexicon_active_model(&self) -> String {
        let (provider_default, enabled) = self
            .runtime
            .config
            .lock()
            .map(|c| {
                let provider = LexiconProvider::parse(&c.shared.lexicon_provider);
                let entry = c.shared.lexicon_provider_models.get(provider.as_str());
                (
                    effective_provider_default_model(provider, entry),
                    effective_provider_enabled_models(provider, entry),
                )
            })
            .unwrap_or_else(|_| {
                (
                    effective_provider_default_model(LexiconProvider::Gemini, None),
                    effective_provider_enabled_models(LexiconProvider::Gemini, None),
                )
            });

        let current = self.lexicon_state.selected_model.trim();
        if !current.is_empty() && enabled.iter().any(|m| m == current) {
            return current.to_string();
        }
        provider_default
    }

    pub(crate) fn lexicon_available_models(&self) -> Vec<String> {
        self.runtime
            .config
            .lock()
            .map(|c| {
                let provider = LexiconProvider::parse(&c.shared.lexicon_provider);
                effective_provider_enabled_models(
                    provider,
                    c.shared.lexicon_provider_models.get(provider.as_str()),
                )
            })
            .unwrap_or_else(|_| effective_provider_enabled_models(LexiconProvider::Gemini, None))
    }

    pub(crate) fn lexicon_is_shelf(&self) -> bool {
        self.lexicon_state.filter_path.is_empty()
            && !self.lexicon_state.filter_index
            && self.query.trim().is_empty()
            && self.lexicon_state.filter_tag.is_none()
            && self.lexicon_state.filter_project.is_none()
    }

    pub(crate) fn lexicon_is_composing(&self) -> bool {
        match self.lexicon_state.input_target {
            LexiconInputTarget::Question => self.lexicon_state.question.marked_range.is_some(),
            LexiconInputTarget::RefSearch => self.lexicon_state.ref_search.marked_range.is_some(),
            LexiconInputTarget::RefPaste => self.lexicon_state.ref_paste.marked_range.is_some(),
            LexiconInputTarget::LibrarySearch => self.marked_range.is_some(),
            LexiconInputTarget::ArchiveModal(ArchiveModalField::Note) => {
                match &self.lexicon_state.modal {
                    Some(LexiconModal::ArchiveLink { note, .. }) => note.marked_range.is_some(),
                    _ => false,
                }
            }
            LexiconInputTarget::None => false,
        }
    }

    fn lexicon_active_field_ref(&self) -> Option<&LexTextField> {
        match self.lexicon_state.input_target {
            LexiconInputTarget::Question => Some(&self.lexicon_state.question),
            LexiconInputTarget::RefSearch => Some(&self.lexicon_state.ref_search),
            LexiconInputTarget::RefPaste => Some(&self.lexicon_state.ref_paste),
            LexiconInputTarget::ArchiveModal(ArchiveModalField::Note) => {
                match &self.lexicon_state.modal {
                    Some(LexiconModal::ArchiveLink { note, .. }) => Some(note),
                    _ => None,
                }
            }
            LexiconInputTarget::LibrarySearch | LexiconInputTarget::None => None,
        }
    }

    fn lexicon_active_field_mut(&mut self) -> Option<&mut LexTextField> {
        match self.lexicon_state.input_target {
            LexiconInputTarget::Question => Some(&mut self.lexicon_state.question),
            LexiconInputTarget::RefSearch => Some(&mut self.lexicon_state.ref_search),
            LexiconInputTarget::RefPaste => Some(&mut self.lexicon_state.ref_paste),
            LexiconInputTarget::ArchiveModal(ArchiveModalField::Note) => {
                match self.lexicon_state.modal.as_mut() {
                    Some(LexiconModal::ArchiveLink { note, .. }) => Some(note),
                    _ => None,
                }
            }
            LexiconInputTarget::LibrarySearch | LexiconInputTarget::None => None,
        }
    }

    pub(crate) fn lexicon_focus_target(
        &mut self,
        target: LexiconInputTarget,
        window: &mut Window,
    ) {
        self.reset_caret_blink();
        if self.lexicon_state.input_target != target {
            self.lexicon_state.input_target = target;
            window.notify_text_input_changed(&self.focus_handle);
        }
    }

    pub(crate) fn lexicon_text_for_range(
        &self,
        range_utf16: Range<usize>,
    ) -> Option<(Range<usize>, String)> {
        self.lexicon_active_field_ref()
            .map(|f| f.text_for_utf16_range(range_utf16))
    }

    pub(crate) fn lexicon_selected_utf16(&self) -> Option<Range<usize>> {
        self.lexicon_active_field_ref().map(|f| f.selected_utf16())
    }

    pub(crate) fn lexicon_marked_utf16(&self) -> Option<Range<usize>> {
        self.lexicon_active_field_ref()
            .and_then(|f| f.marked_utf16())
    }

    pub(crate) fn lexicon_unmark_text(&mut self) -> bool {
        if let Some(f) = self.lexicon_active_field_mut() {
            f.marked_range = None;
            true
        } else {
            false
        }
    }

    pub(crate) fn handle_lexicon_replace_text(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.lexicon_state.input_target == LexiconInputTarget::LibrarySearch {
            return false; // 走主窗口 self.query，复用顶栏搜索
        }
        if self.lexicon_state.input_target == LexiconInputTarget::None {
            return true;
        }
        if self.lexicon_state.busy
            && self.lexicon_state.input_target == LexiconInputTarget::Question
        {
            return true;
        }
        let target = self.lexicon_state.input_target;
        if let Some(field) = self.lexicon_active_field_mut() {
            field.replace_text(range_utf16, text);
        }
        match target {
            LexiconInputTarget::Question => {
                self.sync_lexicon_mention(window);
            }
            LexiconInputTarget::RefSearch => {
                self.refresh_lexicon_ref_picks(true);
            }
            _ => {}
        }
        cx.notify();
        true
    }

    pub(crate) fn handle_lexicon_replace_and_mark(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.lexicon_state.input_target == LexiconInputTarget::LibrarySearch {
            return false;
        }
        if self.lexicon_state.input_target == LexiconInputTarget::None {
            return true;
        }
        if self.lexicon_state.busy
            && self.lexicon_state.input_target == LexiconInputTarget::Question
        {
            return true;
        }
        if let Some(field) = self.lexicon_active_field_mut() {
            field.replace_and_mark(range_utf16, new_text);
        }
        cx.notify();
        true
    }

    pub(crate) fn enter_lexicon_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_lexicon_key_loaded();
        if self.lexicon_state.selected_model.trim().is_empty() {
            self.lexicon_state.selected_model = self.lexicon_active_model();
        }
        self.lexicon_state.model_menu_open = false;
        self.lexicon_state.filter_dropdown = None;
        self.lexicon_state.modal = None;
        self.lexicon_close_refs(false, window);

        let pending = self.runtime.lexicon.take_pending_shell();
        if let Some(p) = pending {
            if p.open_book {
                self.lexicon_browse(Vec::new(), true, window, cx);
                return;
            }
            if let Some(term_name) = p.focus_term_name
                && self.runtime.lexicon.get_archived_by_name(&term_name).is_some()
            {
                self.lexicon_open_detail(term_name, window, cx);
                return;
            }
            if let Some(q) = p.query
                && !q.trim().is_empty()
            {
                self.lexicon_start_fresh(window, cx);
                self.lexicon_submit_question_text(q, window, cx);
                return;
            }
        }

        // 默认主搜索 `shuyu` 回车进入术语簿 → 直接聚焦提问框
        if self.lexicon_state.page == LexiconPage::Archive
            || self.lexicon_state.page == LexiconPage::Detail
            || self.lexicon_state.page == LexiconPage::History
        {
            self.lexicon_start_fresh(window, cx);
        } else {
            self.lexicon_focus_target(LexiconInputTarget::Question, window);
            cx.notify();
        }
    }

    pub(crate) fn lexicon_on_archive_query_changed(&mut self) {
        if self.lexicon_state.page == LexiconPage::Archive {
            self.lexicon_state.saved_archive_scroll_y = px(0.0);
            self.lexicon_state
                .archive_scroll_handle
                .set_offset(point(px(0.0), px(0.0)));
        }
    }

    pub(crate) fn lexicon_show_page(
        &mut self,
        next: LexiconPage,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lexicon_close_refs(false, window);
        self.lexicon_state.model_menu_open = false;
        self.lexicon_state.filter_dropdown = None;
        self.lexicon_state.modal = None;

        if matches!(self.lexicon_state.page, LexiconPage::Home | LexiconPage::Chat) {
            self.lexicon_state.return_page = self.lexicon_state.page;
        }
        let leaving_archive =
            self.lexicon_state.page == LexiconPage::Archive && next != LexiconPage::Archive;
        if leaving_archive && next == LexiconPage::Detail {
            self.lexicon_state.saved_archive_scroll_y =
                self.lexicon_state.archive_scroll_handle.offset().y;
        }

        self.lexicon_state.page = next;
        let next_target = match next {
            LexiconPage::Home | LexiconPage::Chat => LexiconInputTarget::Question,
            LexiconPage::Archive => LexiconInputTarget::LibrarySearch,
            LexiconPage::Detail | LexiconPage::History => LexiconInputTarget::None,
        };
        self.lexicon_focus_target(next_target, window);
        if next == LexiconPage::Archive {
            let y = self.lexicon_state.saved_archive_scroll_y;
            self.lexicon_state
                .archive_scroll_handle
                .set_offset(point(px(0.0), y));
        }
        cx.notify();
    }

    pub(crate) fn lexicon_start_fresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lexicon_stop_generation(window, cx);
        self.lexicon_state.active_thread = None;
        self.lexicon_state.expanded_past_turns.clear();
        self.lexicon_state.expanded_term_details.clear();
        self.lexicon_state.fresh_reveal_turn_id = None;
        self.lexicon_state.just_linked_card = None;
        self.lexicon_state.origin_term = None;
        self.lexicon_state.refs.clear();
        self.lexicon_state.ref_preview_index = None;
        self.lexicon_state.ref_hover_index = None;
        self.lexicon_state.question.clear();
        self.lexicon_state.last_error = None;
        self.lexicon_show_page(LexiconPage::Home, window, cx);
    }

    pub(crate) fn lexicon_browse(
        &mut self,
        path: Vec<String>,
        reset_facets: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if reset_facets {
            self.lexicon_state.filter_tag = None;
            self.lexicon_state.filter_project = None;
            self.lexicon_state.filter_index = false;
            self.query.clear();
            self.marked_range = None;
            window.notify_text_input_changed(&self.focus_handle);
        }
        self.lexicon_state.filter_path = path;
        self.lexicon_state.saved_archive_scroll_y = px(0.0);
        self.lexicon_state
            .archive_scroll_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.lexicon_show_page(LexiconPage::Archive, window, cx);
    }

    pub(crate) fn lexicon_open_detail(
        &mut self,
        term_zh: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.lexicon_state.current_detail_term = Some(term_zh);
        self.lexicon_show_page(LexiconPage::Detail, window, cx);
    }

    pub(crate) fn lexicon_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.lexicon_state.modal.is_some() {
            self.lexicon_state.modal = None;
            let restore = match self.lexicon_state.page {
                LexiconPage::Home | LexiconPage::Chat => LexiconInputTarget::Question,
                LexiconPage::Archive => LexiconInputTarget::LibrarySearch,
                _ => LexiconInputTarget::None,
            };
            self.lexicon_focus_target(restore, window);
            cx.notify();
            return;
        }
        if self.lexicon_state.ref_picker_open {
            self.lexicon_close_refs(true, window);
            cx.notify();
            return;
        }
        if self.lexicon_state.ref_preview_index.take().is_some() {
            self.lexicon_state.ref_hover_index = None;
            cx.notify();
            return;
        }
        match self.lexicon_state.page {
            LexiconPage::Detail => {
                self.lexicon_show_page(LexiconPage::Archive, window, cx);
            }
            LexiconPage::Archive => {
                if !self.lexicon_is_shelf() {
                    self.lexicon_browse(Vec::new(), true, window, cx);
                } else {
                    let target = if self.lexicon_state.return_page == LexiconPage::Chat
                        && self.lexicon_state.active_thread.is_some()
                    {
                        LexiconPage::Chat
                    } else {
                        LexiconPage::Home
                    };
                    self.lexicon_show_page(target, window, cx);
                }
            }
            LexiconPage::History => {
                let target = if self.lexicon_state.return_page == LexiconPage::Chat
                    && self.lexicon_state.active_thread.is_some()
                {
                    LexiconPage::Chat
                } else {
                    LexiconPage::Home
                };
                self.lexicon_show_page(target, window, cx);
            }
            LexiconPage::Chat => {
                if self.lexicon_state.busy {
                    self.lexicon_stop_generation(window, cx);
                    return;
                }
                if let Some(origin) = self.lexicon_state.origin_term.take()
                    && self.runtime.lexicon.get_archived_by_name(&origin).is_some()
                {
                    self.lexicon_open_detail(origin, window, cx);
                    return;
                }
                self.lexicon_start_fresh(window, cx);
            }
            LexiconPage::Home => {
                self.switch_view(ActiveView::Launcher, window, cx);
            }
        }
    }

    pub(crate) fn lexicon_stop_generation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.lexicon_state.busy {
            return;
        }
        self.lexicon_state.ask_gen = self.lexicon_state.ask_gen.wrapping_add(1);
        self.lexicon_state.busy = false;
        if let Some((q, refs)) = self.lexicon_state.pending_backup.take() {
            self.lexicon_state.question.set_text(q);
            self.lexicon_state.refs = refs;
        }
        if let Some(thread) = self.lexicon_state.active_thread.as_mut() {
            if thread.turns.last().is_some_and(|t| t.result.is_none()) {
                thread.turns.pop();
            }
            if thread.turns.is_empty() {
                self.lexicon_state.active_thread = None;
            }
        }
        let next = if self.lexicon_state.active_thread.is_some() {
            LexiconPage::Chat
        } else {
            LexiconPage::Home
        };
        self.lexicon_show_page(next, window, cx);
    }

    pub(crate) fn lexicon_submit_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let q = self.lexicon_state.question.text.trim().to_string();
        if q.is_empty() || self.lexicon_state.busy {
            return;
        }
        self.lexicon_submit_question_text(q, window, cx);
    }

    pub(crate) fn lexicon_submit_question_text(
        &mut self,
        q: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let trimmed = q.trim().to_string();
        if trimmed.is_empty() || self.lexicon_state.busy {
            return;
        }
        self.lexicon_close_refs(false, window);
        self.lexicon_state.model_menu_open = false;

        let provider = self.lexicon_active_provider();
        let Some((api_key, _)) = resolve_provider_api_key(provider) else {
            self.lexicon_state.last_error = Some(format!(
                "尚未配置 {} API Key，请前往「设置 → 术语簿」填入密钥后再提问。",
                provider.display_name()
            ));
            self.toast_warn("未配置密钥");
            cx.notify();
            return;
        };

        let model = self.lexicon_active_model();
        let (base_url, familiar_domains, presets, proxy_url) = self
            .runtime
            .config
            .lock()
            .map(|cfg| {
                (
                    cfg.shared.lexicon_base_url.clone(),
                    cfg.shared.lexicon_familiar_domains.clone(),
                    if cfg.shared.lexicon_presets.is_empty() {
                        default_lexicon_presets()
                    } else {
                        cfg.shared.lexicon_presets.clone()
                    },
                    cfg.device.lexicon_proxy_url.clone(),
                )
            })
            .unwrap_or_else(|_| (String::new(), String::new(), default_lexicon_presets(), None));

        let refs = std::mem::take(&mut self.lexicon_state.refs);
        self.lexicon_state.pending_backup = Some((trimmed.clone(), refs.clone()));
        self.lexicon_state.question.clear();
        self.lexicon_state.last_error = None;

        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let turn_id = format!("turn.{ts}.{}", self.lexicon_state.ask_gen.wrapping_add(1));

        let prior_turns: Vec<LexiconTurn> = self
            .lexicon_state
            .active_thread
            .as_ref()
            .map(|t| t.turns.clone())
            .unwrap_or_default();

        let pending_turn = LexiconTurn {
            id: turn_id.clone(),
            q: trimmed.clone(),
            model: model.clone(),
            refs: refs.clone(),
            result: None,
            tune: None,
            created_at_ms: ts,
        };

        if let Some(thread) = self.lexicon_state.active_thread.as_mut() {
            thread.turns.push(pending_turn);
            thread.updated_at_ms = ts;
        } else {
            self.lexicon_state.active_thread = Some(LexiconThread {
                id: format!("thread.{ts}"),
                turns: vec![pending_turn],
                updated_at_ms: ts,
            });
        }

        self.lexicon_state.ask_gen = self.lexicon_state.ask_gen.wrapping_add(1);
        let req_gen = self.lexicon_state.ask_gen;
        self.lexicon_state.busy = true;
        self.lexicon_show_page(LexiconPage::Chat, window, cx);
        self.lexicon_state.chat_scroll_handle.scroll_to_bottom();

        let req = GeminiAskRequest {
            provider,
            base_url,
            api_key,
            model,
            proxy_url,
            question: trimmed,
            familiar_domains,
            presets,
            prior_turns,
            refs,
        };

        cx.spawn(async move |weak, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move { ask_with_gemini(&req) })
                .await;
            let _ = weak.update(cx, |this, cx| {
                if this.lexicon_state.ask_gen != req_gen {
                    return;
                }
                this.lexicon_state.busy = false;
                match outcome {
                    Ok(result) => {
                        this.lexicon_state.pending_backup = None;
                        this.lexicon_state.last_error = None;
                        let mut reveal_idx = None;
                        if let Some(thread) = this.lexicon_state.active_thread.as_mut() {
                            let tid = thread.id.clone();
                            let last_ix = thread.turns.len().saturating_sub(1);
                            if let Some(last) = thread.turns.last_mut()
                                && last.id == turn_id
                            {
                                last.result = Some(result);
                                reveal_idx = Some(last_ix);
                                if let Some(LexiconTurnResult::Answer(ref ans)) = last.result {
                                    let turn_snapshot = last.clone();
                                    for card in
                                        std::iter::once(ans).chain(ans.related_terms.iter())
                                    {
                                        let _ = this
                                            .runtime
                                            .lexicon
                                            .attach_turn_if_archived(&tid, &turn_snapshot, card);
                                    }
                                }
                            }
                            let snapshot = thread.clone();
                            this.runtime.lexicon.upsert_thread(snapshot);
                        }
                        this.lexicon_state.fresh_reveal_turn_id = Some(turn_id.clone());
                        this.lexicon_state.fresh_reveal_epoch =
                            this.lexicon_state.fresh_reveal_epoch.wrapping_add(1);
                        this.lexicon_state.just_linked_card = None;
                        if let Some(ix) = reveal_idx {
                            this.lexicon_state
                                .chat_scroll_handle
                                .scroll_to_top_of_item(ix);
                        } else {
                            this.lexicon_state.chat_scroll_handle.scroll_to_bottom();
                        }
                    }
                    Err(err) => {
                        if let Some(thread) = this.lexicon_state.active_thread.as_mut() {
                            if thread.turns.last().is_some_and(|t| t.id == turn_id) {
                                thread.turns.pop();
                            }
                            if thread.turns.is_empty() {
                                this.lexicon_state.active_thread = None;
                                this.lexicon_state.page = LexiconPage::Home;
                            }
                        }
                        if let Some((q_back, refs_back)) = this.lexicon_state.pending_backup.take()
                        {
                            this.lexicon_state.question.set_text(q_back);
                            this.lexicon_state.refs = refs_back;
                        }
                        this.lexicon_state.last_error = Some(err.clone());
                        this.toast_warn(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn lexicon_open_refs(
        &mut self,
        mention: Option<MentionToken>,
        window: &mut Window,
    ) {
        if !self.lexicon_state.ref_picker_open {
            self.lexicon_state.ref_scope = RefScope::All;
            self.lexicon_state.ref_paste.clear();
            self.lexicon_state.ref_paste_mode = false;
            self.lexicon_state.ref_picker_open = true;
            self.lexicon_state.model_menu_open = false;
        }
        self.lexicon_state.ref_mention = mention.clone();
        if let Some(tok) = &mention {
            self.lexicon_state.ref_search.set_text(tok.query.clone());
            // 原句 @ / 筛选时，焦点留在提问框，避免输入中断或丢字
            self.lexicon_focus_target(LexiconInputTarget::Question, window);
        } else {
            self.lexicon_state.ref_search.clear();
            // 点击「引用」按钮打开时，自动聚焦引用搜索框（搜索优先）
            self.lexicon_focus_target(LexiconInputTarget::RefSearch, window);
        }
        self.refresh_lexicon_ref_picks(true);
    }

    pub(crate) fn lexicon_close_refs(&mut self, restore_question_focus: bool, window: &mut Window) {
        if !self.lexicon_state.ref_picker_open {
            return;
        }
        self.lexicon_state.ref_picker_open = false;
        self.lexicon_state.ref_paste_mode = false;
        self.lexicon_state.ref_mention = None;
        self.lexicon_state.ref_cursor = None;
        self.lexicon_state.ref_scrollbar_dragging = None;
        self.lexicon_state.ref_scrollbar_hovered = false;
        if restore_question_focus
            && matches!(self.lexicon_state.page, LexiconPage::Home | LexiconPage::Chat)
        {
            self.lexicon_focus_target(LexiconInputTarget::Question, window);
        }
    }

    pub(crate) fn sync_lexicon_mention(&mut self, window: &mut Window) {
        if self.lexicon_state.busy
            || self.lexicon_state.input_target != LexiconInputTarget::Question
        {
            return;
        }
        if let Some(tok) = detect_mention(
            &self.lexicon_state.question.text,
            self.lexicon_state.question.cursor,
        ) {
            self.lexicon_open_refs(Some(tok), window);
        } else if self.lexicon_state.ref_mention.is_some() {
            self.lexicon_close_refs(false, window);
        }
    }

    pub(crate) fn refresh_lexicon_ref_picks(&mut self, reset_scroll: bool) {
        let archived = self.runtime.lexicon.list_archived();
        let threads = self.runtime.lexicon.list_threads();
        let out = filter_refs(
            &self.lexicon_state.ref_search.text,
            &self.lexicon_state.question.text,
            self.lexicon_state.ref_mention.as_ref(),
            self.lexicon_state.ref_scope,
            &archived,
            &threads,
        );
        if out.query_empty {
            self.lexicon_state.ref_scope = RefScope::All;
        }
        self.lexicon_state.ref_picks = out.items;
        self.lexicon_state.ref_suggest_heading = out.suggest_heading;
        self.lexicon_state.ref_show_scope_tabs = out.show_scope_tabs;
        self.lexicon_state.ref_cursor = out.initial_cursor;
        if reset_scroll {
            self.lexicon_state.ref_scroll_top = 0.0;
        }
    }

    fn lexicon_ref_viewport_height(&self) -> f32 {
        (self.lexicon_state.ref_picks.len() as f32 * REF_ROW_HEIGHT).min(REF_LIST_MAX_HEIGHT)
    }

    fn lexicon_sync_ref_scroll(&mut self, next_scroll_top: f32) {
        let viewport_h = self.lexicon_ref_viewport_height();
        let max_scroll =
            (self.lexicon_state.ref_picks.len() as f32 * REF_ROW_HEIGHT - viewport_h).max(0.0);
        let clamped = next_scroll_top.clamp(0.0, max_scroll);
        self.lexicon_state.ref_scroll_top = clamped;
        // 滚出可见区的选项立即取消选中，防止回车误引
        if let Some(c) = self.lexicon_state.ref_cursor
            && !is_ref_row_visible(c, REF_ROW_HEIGHT, clamped, viewport_h)
        {
            self.lexicon_state.ref_cursor = None;
        }
    }

    pub(crate) fn lexicon_attach_ref(
        &mut self,
        item: LexiconRef,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.lexicon_state.refs.iter().any(|r| r.same_target(&item)) {
            self.lexicon_state.refs.push(item.clone());
        }
        if let Some(mention) = self.lexicon_state.ref_mention.take() {
            let (next_text, next_cursor) =
                apply_mention_removal(&self.lexicon_state.question.text, &mention);
            self.lexicon_state.question.text = next_text;
            self.lexicon_state.question.cursor = next_cursor;
            self.lexicon_state.question.marked_range = None;
        }
        self.lexicon_close_refs(true, window);
        self.lexicon_state.ref_preview_index = None;
        self.lexicon_state.ref_hover_index = None;
        cx.notify();
    }

    pub(crate) fn lexicon_pick_local_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lexicon_state.file_dialog_open = true;
        let rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("选择参考图片".into()),
        });
        cx.spawn_in(window, async move |weak, cx| {
            let picked = rx.await;
            let _ = weak.update_in(cx, |this, window, cx| {
                this.lexicon_state.file_dialog_open = false;
                if let Ok(Ok(Some(paths))) = picked
                    && let Some(path) = paths.into_iter().next()
                {
                    if let Some(img_ref) = LexiconRef::from_local_image(&path) {
                        this.lexicon_attach_ref(img_ref, window, cx);
                    } else {
                        this.toast_warn("不支持该图片格式");
                        cx.notify();
                    }
                } else {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn lexicon_quick_link_card(
        &mut self,
        card_key: usize,
        thread_id: String,
        turn: LexiconTurn,
        answer: LexiconAnswer,
        cx: &mut Context<Self>,
    ) {
        let existing = self
            .runtime
            .lexicon
            .find_matching_archived(&answer.term_zh, &answer.term_en);

        let path = existing
            .as_ref()
            .map(|e| e.path.clone())
            .unwrap_or_else(|| answer.path.clone());

        let mut merged_tags = existing
            .as_ref()
            .map(|e| e.tags.clone())
            .unwrap_or_default();
        for t in &answer.tags {
            if !merged_tags.iter().any(|x| x == t) {
                merged_tags.push(t.clone());
            }
        }

        let mut merged_projects = existing
            .as_ref()
            .map(|e| e.projects.clone())
            .unwrap_or_default();
        for p in &answer.projects {
            if !merged_projects.iter().any(|x| x == p) {
                merged_projects.push(p.clone());
            }
        }

        let note = existing
            .as_ref()
            .map(|e| e.note.clone())
            .unwrap_or_default();

        let _ = self.runtime.lexicon.link_turn_to_archive(ArchiveLinkRequest {
            thread_id,
            turn,
            answer,
            path,
            tags: merged_tags,
            projects: merged_projects,
            note,
        });

        self.lexicon_state.link_anim_epoch = self.lexicon_state.link_anim_epoch.wrapping_add(1);
        self.lexicon_state.just_linked_card =
            Some((card_key, self.lexicon_state.link_anim_epoch));
        cx.notify();
    }

    fn lexicon_open_archive_modal(
        &mut self,
        term_zh: String,
        thread_id: Option<String>,
        turn: Option<LexiconTurn>,
        answer: Option<LexiconAnswer>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let existing = self.runtime.lexicon.get_archived_by_name(&term_zh);
        let is_edit_only = turn.is_none();
        let existing_turn_count = existing.as_ref().map(|e| e.linked_turns.len()).unwrap_or(0);

        let path = existing
            .as_ref()
            .map(|e| e.path.clone())
            .or_else(|| answer.as_ref().map(|a| a.path.clone()))
            .unwrap_or_else(|| ["设计".into(), "视觉设计".into(), "印刷效果".into()]);

        let mut merged_tags = existing
            .as_ref()
            .map(|e| e.tags.clone())
            .unwrap_or_default();
        if let Some(a) = &answer {
            for t in &a.tags {
                if !merged_tags.iter().any(|x| x == t) {
                    merged_tags.push(t.clone());
                }
            }
        }

        let mut merged_projects = existing
            .as_ref()
            .map(|e| e.projects.clone())
            .unwrap_or_default();
        if let Some(a) = &answer {
            for p in &a.projects {
                if !merged_projects.iter().any(|x| x == p) {
                    merged_projects.push(p.clone());
                }
            }
        }

        let note = existing
            .as_ref()
            .map(|e| e.note.clone())
            .unwrap_or_default();

        self.lexicon_state.modal = Some(LexiconModal::ArchiveLink {
            term_zh,
            existing_turn_count,
            is_edit_only,
            thread_id,
            turn,
            answer,
            path,
            open_level: None,
            tags: LexTextField::from_str(&merged_tags.join("，")),
            projects: LexTextField::from_str(&merged_projects.join("，")),
            note: LexTextField::from_str(&note),
        });
        self.lexicon_focus_target(
            LexiconInputTarget::ArchiveModal(ArchiveModalField::Note),
            window,
        );
        cx.notify();
    }

    fn lexicon_commit_archive_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(LexiconModal::ArchiveLink {
            term_zh,
            is_edit_only,
            thread_id,
            turn,
            answer,
            path,
            tags,
            projects,
            note,
            ..
        }) = self.lexicon_state.modal.take()
        else {
            return;
        };

        let mut path = path;
        path[2].clear();
        let tag_vec = split_csv_tokens(&tags.text);
        let proj_vec = split_csv_tokens(&projects.text);

        if is_edit_only {
            self.runtime.lexicon.edit_archived_metadata(
                &term_zh,
                path,
                tag_vec,
                proj_vec,
                note.text,
            );
            self.lexicon_open_detail(term_zh, window, cx);
            self.toast_success("已保存");
        } else if let (Some(tid), Some(turn), Some(answer)) = (thread_id, turn, answer) {
            let _ = self.runtime.lexicon.link_turn_to_archive(ArchiveLinkRequest {
                thread_id: tid,
                turn,
                answer,
                path,
                tags: tag_vec,
                projects: proj_vec,
                note: note.text,
            });
            self.lexicon_focus_target(LexiconInputTarget::Question, window);
            self.toast_success("已存进词库");
        }
        cx.notify();
    }

    pub(crate) fn lexicon_apply_slider_value(
        &mut self,
        target: &SliderTarget,
        raw_val: f32,
        cx: &mut Context<Self>,
    ) {
        match target {
            SliderTarget::ChatTurn {
                thread_id,
                turn_id,
                effect,
            } => {
                let clamped = effect.clamp_tune(raw_val);
                if let Some(thread) = self.lexicon_state.active_thread.as_mut()
                    && thread.id == *thread_id
                    && let Some(turn) = thread.turns.iter_mut().find(|t| t.id == *turn_id)
                {
                    turn.tune = Some(clamped);
                }
                self.runtime
                    .lexicon
                    .update_thread_turn_tune(thread_id, turn_id, clamped);
                cx.notify();
            }
            SliderTarget::DetailTerm { term_zh, effect } => {
                let clamped = effect.clamp_tune(raw_val);
                self.runtime.lexicon.update_archived_tune(term_zh, clamped);
                cx.notify();
            }
        }
    }

    pub(crate) fn handle_lexicon_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<Self>,
    ) {
        if let Some((start_y, start_scroll)) = self.lexicon_state.ref_scrollbar_dragging {
            let viewport_h = self.lexicon_ref_viewport_height();
            if let Some(metrics) = compute_scrollbar_metrics(
                self.lexicon_state.ref_picks.len(),
                REF_ROW_HEIGHT,
                viewport_h,
                start_scroll,
            ) {
                let dy = f32::from(event.position.y) - start_y;
                let desired_thumb_top = metrics.thumb_top + dy;
                let next_scroll = scroll_top_from_thumb_y(metrics, desired_thumb_top);
                self.lexicon_sync_ref_scroll(next_scroll);
                cx.notify();
            }
        }
        if let Some((target, bounds)) = self.lexicon_state.slider_dragging.clone() {
            let w = f32::from(bounds.size.width).max(1.0);
            let rel = ((f32::from(event.position.x) - f32::from(bounds.origin.x)) / w)
                .clamp(0.0, 1.0);
            let effect = match &target {
                SliderTarget::ChatTurn { effect, .. } | SliderTarget::DetailTerm { effect, .. } => {
                    *effect
                }
            };
            let (_, min, max, _, _, _) = effect.control_spec();
            let val = min + rel * (max - min);
            self.lexicon_apply_slider_value(&target, val, cx);
        }
    }

    pub(crate) fn handle_lexicon_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if self.lexicon_state.ref_scrollbar_dragging.is_some() {
            self.lexicon_state.ref_scrollbar_dragging = None;
            changed = true;
        }
        if self.lexicon_state.slider_dragging.is_some() {
            self.lexicon_state.slider_dragging = None;
            changed = true;
        }
        if changed {
            cx.notify();
        }
    }

    pub(crate) fn handle_lexicon_paste(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.lexicon_state.input_target == LexiconInputTarget::LibrarySearch {
            return false;
        }
        if self.lexicon_state.input_target == LexiconInputTarget::None {
            return true;
        }
        let payload = if matches!(
            self.lexicon_state.input_target,
            LexiconInputTarget::RefSearch | LexiconInputTarget::ArchiveModal(_)
        ) {
            text.trim()
        } else {
            text
        };
        self.handle_lexicon_replace_text(None, payload, window, cx)
    }

    pub(crate) fn handle_lexicon_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.lexicon_is_composing() {
            return true;
        }

        let cmd_mod = if cfg!(target_os = "macos") {
            event.keystroke.modifiers.platform
        } else {
            event.keystroke.modifiers.control
        };
        let key = event.keystroke.key.as_str();

        // 1. 弹窗优先拦截
        if self.lexicon_state.modal.is_some() {
            match key {
                "escape" => {
                    self.lexicon_back(window, cx);
                    return true;
                }
                "tab" => {
                    if let LexiconInputTarget::ArchiveModal(_) = self.lexicon_state.input_target {
                        self.lexicon_focus_target(
                            LexiconInputTarget::ArchiveModal(ArchiveModalField::Note),
                            window,
                        );
                        cx.notify();
                    }
                    return true;
                }
                "enter" => {
                    if matches!(self.lexicon_state.modal, Some(LexiconModal::ArchiveLink { .. })) {
                        self.lexicon_commit_archive_modal(window, cx);
                    } else if let Some(LexiconModal::RemoveConfirm { term_zh }) =
                        self.lexicon_state.modal.take()
                    {
                        self.runtime.lexicon.remove_archived(&term_zh);
                        self.lexicon_state.origin_term = None;
                        self.lexicon_browse(Vec::new(), true, window, cx);
                        self.toast_success("已移出词库");
                    }
                    cx.notify();
                    return true;
                }
                "backspace" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.backspace();
                        cx.notify();
                    }
                    return true;
                }
                "delete" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.delete_forward();
                        cx.notify();
                    }
                    return true;
                }
                "left" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.move_left();
                        cx.notify();
                    }
                    return true;
                }
                "right" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.move_right();
                        cx.notify();
                    }
                    return true;
                }
                "home" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.move_home();
                        cx.notify();
                    }
                    return true;
                }
                "end" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.move_end();
                        cx.notify();
                    }
                    return true;
                }
                _ => return true,
            }
        }

        // 2. 引用下拉打开时：优先拦截 Esc / 上下键 / 回车 / Tab / 粘贴文字
        if self.lexicon_state.ref_picker_open {
            if key == "escape" {
                self.lexicon_close_refs(true, window);
                cx.notify();
                return true;
            }
            if self.lexicon_state.ref_paste_mode {
                match key {
                    "enter" if cmd_mod => {
                        let txt = self.lexicon_state.ref_paste.text.clone();
                        if let Some(r) = LexiconRef::from_pasted_text(&txt) {
                            self.lexicon_attach_ref(r, window, cx);
                        }
                        return true;
                    }
                    "enter" => {
                        self.lexicon_state.ref_paste.replace_text(None, "\n");
                        cx.notify();
                        return true;
                    }
                    "backspace" => {
                        self.lexicon_state.ref_paste.backspace();
                        cx.notify();
                        return true;
                    }
                    "delete" => {
                        self.lexicon_state.ref_paste.delete_forward();
                        cx.notify();
                        return true;
                    }
                    "left" => {
                        self.lexicon_state.ref_paste.move_left();
                        cx.notify();
                        return true;
                    }
                    "right" => {
                        self.lexicon_state.ref_paste.move_right();
                        cx.notify();
                        return true;
                    }
                    "home" => {
                        self.lexicon_state.ref_paste.move_home();
                        cx.notify();
                        return true;
                    }
                    "end" => {
                        self.lexicon_state.ref_paste.move_end();
                        cx.notify();
                        return true;
                    }
                    _ => return true,
                }
            }

            match key {
                "tab" => {
                    if self.lexicon_state.input_target == LexiconInputTarget::Question {
                        self.lexicon_close_refs(false, window);
                        cx.notify();
                    }
                    return true;
                }
                "down" | "up" => {
                    let count = self.lexicon_state.ref_picks.len();
                    let viewport_h = self.lexicon_ref_viewport_height();
                    if let Some(next_idx) = step_ref_cursor(
                        self.lexicon_state.ref_cursor,
                        key == "down",
                        count,
                        REF_ROW_HEIGHT,
                        self.lexicon_state.ref_scroll_top,
                        viewport_h,
                    ) {
                        self.lexicon_state.ref_cursor = Some(next_idx);
                        let next_scroll = scroll_top_for_nearest(
                            next_idx,
                            count,
                            REF_ROW_HEIGHT,
                            self.lexicon_state.ref_scroll_top,
                            viewport_h,
                        );
                        self.lexicon_state.ref_scroll_top = next_scroll;
                    }
                    cx.notify();
                    return true;
                }
                "enter" if !event.keystroke.modifiers.shift => {
                    // 关键防护：不误发提问；滚出可见区或未预选（空搜）时不误引！
                    if !event.is_held
                        && let Some(idx) = self.lexicon_state.ref_cursor
                        && is_ref_row_visible(
                            idx,
                            REF_ROW_HEIGHT,
                            self.lexicon_state.ref_scroll_top,
                            self.lexicon_ref_viewport_height(),
                        )
                        && let Some(cand) = self.lexicon_state.ref_picks.get(idx).cloned()
                    {
                        self.lexicon_attach_ref(cand.item, window, cx);
                    }
                    return true;
                }
                "left" | "right" | "home" | "end" => {
                    if self.lexicon_state.input_target == LexiconInputTarget::Question {
                        if let Some(f) = self.lexicon_active_field_mut() {
                            match key {
                                "left" => {
                                    f.move_left();
                                }
                                "right" => {
                                    f.move_right();
                                }
                                "home" => f.move_home(),
                                "end" => f.move_end(),
                                _ => {}
                            }
                        }
                        self.lexicon_close_refs(false, window);
                        cx.notify();
                        return true;
                    } else if let Some(f) = self.lexicon_active_field_mut() {
                        match key {
                            "left" => {
                                f.move_left();
                            }
                            "right" => {
                                f.move_right();
                            }
                            "home" => f.move_home(),
                            "end" => f.move_end(),
                            _ => {}
                        }
                        cx.notify();
                        return true;
                    }
                }
                "backspace" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.backspace();
                    }
                    if self.lexicon_state.input_target == LexiconInputTarget::Question {
                        self.sync_lexicon_mention(window);
                    } else {
                        self.refresh_lexicon_ref_picks(true);
                    }
                    cx.notify();
                    return true;
                }
                "delete" => {
                    if let Some(f) = self.lexicon_active_field_mut() {
                        f.delete_forward();
                    }
                    if self.lexicon_state.input_target == LexiconInputTarget::Question {
                        self.sync_lexicon_mention(window);
                    } else {
                        self.refresh_lexicon_ref_picks(true);
                    }
                    cx.notify();
                    return true;
                }
                _ => {
                    // 其它字符交由 EntityInputHandler 处理，不让外层快捷键拦截
                    return !cmd_mod;
                }
            }
        }

        // 3. 词库页（复用顶栏搜索 self.query）
        if self.lexicon_state.page == LexiconPage::Archive {
            match key {
                "escape" => {
                    if self.lexicon_state.filter_dropdown.is_some() {
                        self.lexicon_state.filter_dropdown = None;
                        cx.notify();
                    } else if !self.query.is_empty() {
                        self.query.clear();
                        self.marked_range = None;
                        window.notify_text_input_changed(&self.focus_handle);
                        cx.notify();
                    } else {
                        self.lexicon_back(window, cx);
                    }
                    return true;
                }
                "enter" => {
                    if !event.is_held && !self.query.trim().is_empty() {
                        let items = self.lexicon_filtered_archive_items();
                        if let Some(first) = items.first() {
                            self.lexicon_open_detail(first.term_zh.clone(), window, cx);
                        }
                    }
                    return true;
                }
                "backspace" => {
                    if self.query.pop().is_some() {
                        window.notify_text_input_changed(&self.focus_handle);
                        cx.notify();
                    }
                    return true;
                }
                _ => return false,
            }
        }

        // 4. 首页与对话页（提问框焦点）
        if matches!(self.lexicon_state.page, LexiconPage::Home | LexiconPage::Chat) {
            if key == "escape" {
                if self.lexicon_state.model_menu_open {
                    self.lexicon_state.model_menu_open = false;
                    cx.notify();
                } else {
                    self.lexicon_back(window, cx);
                }
                return true;
            }
            if key == "enter" {
                if event.keystroke.modifiers.shift {
                    if !self.lexicon_state.busy {
                        self.lexicon_state.question.replace_text(None, "\n");
                        cx.notify();
                    }
                } else if !event.is_held && !self.lexicon_state.busy {
                    self.lexicon_submit_question(window, cx);
                }
                return true;
            }
            if !self.lexicon_state.busy {
                match key {
                    "backspace" => {
                        if self.lexicon_state.question.backspace() {
                            self.sync_lexicon_mention(window);
                            cx.notify();
                        }
                        return true;
                    }
                    "delete" => {
                        if self.lexicon_state.question.delete_forward() {
                            self.sync_lexicon_mention(window);
                            cx.notify();
                        }
                        return true;
                    }
                    "left" => {
                        self.lexicon_state.question.move_left();
                        cx.notify();
                        return true;
                    }
                    "right" => {
                        self.lexicon_state.question.move_right();
                        cx.notify();
                        return true;
                    }
                    "home" => {
                        self.lexicon_state.question.move_home();
                        cx.notify();
                        return true;
                    }
                    "end" => {
                        self.lexicon_state.question.move_end();
                        cx.notify();
                        return true;
                    }
                    _ => {}
                }
            }
            return true;
        }

        // 5. 详情页 / 对话历史页
        if key == "escape" {
            self.lexicon_back(window, cx);
            return true;
        }
        true
    }

    fn lexicon_filtered_archive_all(&self) -> Vec<ArchivedTerm> {
        let q = self.query.trim();
        let tag = self.lexicon_state.filter_tag.as_deref();
        let proj = self.lexicon_state.filter_project.as_deref();
        self.runtime
            .lexicon
            .list_archived()
            .into_iter()
            .filter(|item| {
                archived_matches_filter_query(item, q)
                    && tag.is_none_or(|t| item.tags.iter().any(|x| x == t))
                    && proj.is_none_or(|p| item.projects.iter().any(|x| x == p))
            })
            .collect()
    }

    fn lexicon_filtered_archive_items(&self) -> Vec<ArchivedTerm> {
        let all = self.lexicon_filtered_archive_all();
        let path = &self.lexicon_state.filter_path;
        all.into_iter()
            .filter(|item| {
                path.iter()
                    .enumerate()
                    .all(|(i, v)| item.path.get(i).is_some_and(|seg| seg == v))
            })
            .collect()
    }

    pub(crate) fn render_lexicon_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = LexPalette::from_theme(self.theme);
        let page = self.lexicon_state.page;

        let header = self.render_lexicon_header(p, cx);
        let body = match page {
            LexiconPage::Home => self.render_lexicon_home(p, cx),
            LexiconPage::Chat => self.render_lexicon_chat(p, cx),
            LexiconPage::Archive => self.render_lexicon_archive(p, cx),
            LexiconPage::Detail => self.render_lexicon_detail(p, cx),
            LexiconPage::History => self.render_lexicon_history(p, cx),
        };

        let show_bottom_composer = page == LexiconPage::Chat;

        div()
            .id("lex-root")
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .flex()
            .flex_col()
            .bg(self.theme.window_bg)
            .text_color(p.ink)
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.handle_lexicon_mouse_move(ev, cx);
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                this.handle_lexicon_mouse_up(ev, cx);
            }))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, _, cx| {
                    this.handle_lexicon_mouse_up(ev, cx);
                }),
            )
            .child(header)
            .child(body)
            .when(show_bottom_composer, |el| {
                el.child(self.render_lexicon_composer(p, false, cx))
            })
            .when(self.lexicon_state.ref_picker_open, |el| {
                el.child(self.render_lexicon_ref_picker(p, cx))
            })
            .when(self.lexicon_state.model_menu_open, |el| {
                el.child(self.render_lexicon_model_menu(p, cx))
            })
            .when_some(self.lexicon_state.filter_dropdown, |el, dd| {
                el.child(self.render_lexicon_facet_menu(p, dd, cx))
            })
            .when_some(self.lexicon_state.modal.as_ref(), |el, modal| {
                el.child(self.render_lexicon_modal(p, modal, cx))
            })
            .into_any_element()
    }

    fn render_lexicon_header(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let page = self.lexicon_state.page;
        let searching = page == LexiconPage::Archive;
        let shelf = self.lexicon_is_shelf();
        let archive_count = self.runtime.lexicon.count();

        let back_label = if searching && !shelf {
            "全部术语"
        } else {
            "术语簿"
        };
        let mode_label = match page {
            LexiconPage::Home => "查词提问",
            LexiconPage::Chat => "词条释义",
            LexiconPage::Detail => "术语详情",
            LexiconPage::History => "最近对话",
            LexiconPage::Archive => "",
        };

        let search_placeholder = if let Some(last) = self.lexicon_state.filter_path.last() {
            format!("在「{last}」中搜索…")
        } else {
            "搜索全部术语…".into()
        };
        let has_query = !self.query.is_empty();
        let (q_pre, q_marked, q_suf) = if let Some(r) = &self.marked_range {
            let s = r.start.min(self.query.len());
            let e = r.end.min(self.query.len()).max(s);
            (
                self.query[..s].to_string(),
                Some(self.query[s..e].to_string()),
                self.query[e..].to_string(),
            )
        } else {
            (self.query.clone(), None, String::new())
        };

        let caret_visible = self.caret_visible();
        let nav_btn = |id: &'static str,
                       icon_path: &'static str,
                       label: String,
                       pressed: bool| {
            div()
                .id(id)
                .h(px(28.0))
                .px(px(7.0))
                .rounded(px(5.0))
                .bg(if pressed { p.sel } else { rgba(0x00000000) })
                .hover(|s| s.bg(p.hover))
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(12.0))
                .text_color(if pressed { p.ink } else { p.sub })
                .cursor_pointer()
                .child(
                    svg()
                        .path(icon_path)
                        .size(px(14.0))
                        .text_color(if pressed { p.ink } else { p.sub }),
                )
                .when(!label.is_empty(), |el| el.child(label))
        };

        div()
            .h(px(48.0))
            .flex_shrink_0()
            .px(px(12.0))
            .border_b_1()
            .border_color(p.line)
            .flex()
            .items_center()
            .gap(px(5.0))
            .window_control_area(gpui::WindowControlArea::Drag)
            .child(
                div()
                    .id("lx-back")
                    .h(px(28.0))
                    .px(px(7.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(px(14.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.ink)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_back(window, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/arrow-left.svg")
                            .size(px(14.0))
                            .text_color(p.ink),
                    )
                    .child(back_label),
            )
            .when(!searching, |bar| {
                bar.child(
                    div()
                        .pl(px(10.0))
                        .ml(px(2.0))
                        .border_l_1()
                        .border_color(p.line)
                        .text_size(px(12.0))
                        .text_color(p.sub)
                        .whitespace_nowrap()
                        .child(mode_label),
                )
                .child(div().flex_1())
            })
            .when(searching, |bar| {
                bar.child(
                    div()
                        .id("lx-query-box")
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(30.0))
                        .pl(px(12.0))
                        .pr(px(4.0))
                        .border_l_1()
                        .border_color(p.line)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_text()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.lexicon_focus_target(LexiconInputTarget::LibrarySearch, window);
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .path("icons/search.svg")
                                .size(px(14.5))
                                .flex_shrink_0()
                                .text_color(p.sub),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .flex()
                                .items_center()
                                .text_size(px(13.5))
                                .child(if has_query {
                                    div()
                                        .flex()
                                        .items_center()
                                        .text_color(p.ink)
                                        .child(SharedString::from(q_pre))
                                        .when_some(q_marked, |el, mk| {
                                            el.child(
                                                div()
                                                    .border_b_1()
                                                    .border_color(p.accent)
                                                    .text_color(p.accent)
                                                    .child(SharedString::from(mk)),
                                            )
                                        })
                                        .child(SharedString::from(q_suf))
                                        .when(
                                            self.lexicon_state.input_target
                                                == LexiconInputTarget::LibrarySearch,
                                            |el| {
                                                el.child(
                                                    div()
                                                        .ml(px(1.0))
                                                        .w(px(1.5))
                                                        .h(px(15.0))
                                                        .bg(p.accent)
                                                        .opacity(if caret_visible {
                                                            1.0
                                                        } else {
                                                            0.0
                                                        }),
                                                )
                                            },
                                        )
                                } else {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(2.0))
                                        .when(
                                            self.lexicon_state.input_target
                                                == LexiconInputTarget::LibrarySearch,
                                            |el| {
                                                el.child(
                                                    div()
                                                        .w(px(1.5))
                                                        .h(px(15.0))
                                                        .bg(p.accent)
                                                        .opacity(if caret_visible {
                                                            1.0
                                                        } else {
                                                            0.0
                                                        }),
                                                )
                                            },
                                        )
                                        .child(
                                            div()
                                                .text_color(p.sub)
                                                .whitespace_nowrap()
                                                .child(search_placeholder),
                                        )
                                }),
                        )
                        .when(has_query, |el| {
                            el.child(
                                div()
                                    .id("lx-query-clear")
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(4.0))
                                    .hover(|s| s.bg(p.hover))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.query.clear();
                                        this.marked_range = None;
                                        window.notify_text_input_changed(&this.focus_handle);
                                        this.lexicon_focus_target(
                                            LexiconInputTarget::LibrarySearch,
                                            window,
                                        );
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/x.svg")
                                            .size(px(12.0))
                                            .text_color(p.sub),
                                    ),
                            )
                        }),
                )
            })
            .when(page != LexiconPage::Home, |bar| {
                bar.child(
                    nav_btn("lx-start", "icons/plus.svg", "新提问".into(), false).on_click(
                        cx.listener(|this, _, window, cx| {
                            this.lexicon_start_fresh(window, cx);
                        }),
                    ),
                )
            })
            .child(
                nav_btn(
                    "lx-history",
                    "icons/history.svg",
                    "对话".into(),
                    page == LexiconPage::History,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    let next = if this.lexicon_state.page == LexiconPage::History {
                        if this.lexicon_state.return_page == LexiconPage::Chat
                            && this.lexicon_state.active_thread.is_some()
                        {
                            LexiconPage::Chat
                        } else {
                            LexiconPage::Home
                        }
                    } else {
                        LexiconPage::History
                    };
                    this.lexicon_show_page(next, window, cx);
                })),
            )
            .when(!searching, |bar| {
                bar.child(
                    nav_btn(
                        "lx-archive",
                        "icons/book.svg",
                        format!("词库 {archive_count}"),
                        page == LexiconPage::Detail,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_browse(Vec::new(), true, window, cx);
                    })),
                )
            })
            .child(
                div()
                    .id("lx-settings")
                    .flex_shrink_0()
                    .w(px(28.0))
                    .h(px(28.0))
                    .rounded(px(6.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_state.modal = None;
                        this.lexicon_focus_target(LexiconInputTarget::None, window);
                        this.query.clear();
                        this.marked_range = None;
                        this.clear_settings_draft();
                        this.settings_tab = SettingsTab::Lexicon;
                        this.switch_view(ActiveView::Settings, window, cx);
                    }))
                    .child(
                        svg()
                            .path("icons/settings.svg")
                            .size(px(14.5))
                            .text_color(p.sub),
                    ),
            )
            .into_any_element()
    }

    fn render_lexicon_home(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let missing_key = self.cached_lexicon_key_source.is_none();

        div()
            .id("lx-home-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(40.0))
            .pb(px(16.0))
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(96.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(px(22.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child("这个现象叫什么？"),
                    )
                    .child(
                        svg()
                            .path("icons/lex-art.svg")
                            .w(px(114.0))
                            .h(px(74.0))
                            .text_color(p.metal),
                    ),
            )
            .child(self.render_lexicon_composer(p, true, cx))
            .when_some(self.lexicon_state.last_error.as_ref(), |el, err| {
                el.child(
                    div()
                        .mb(px(10.0))
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(7.0))
                        .bg(p.well)
                        .border_1()
                        .border_color(p.danger)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(px(12.0))
                                .text_color(p.danger)
                                .child(err.clone()),
                        )
                        .when(missing_key, |row| {
                            row.child(
                                div()
                                    .id("lx-home-go-settings")
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .bg(p.metal)
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.foot)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.settings_tab = SettingsTab::Lexicon;
                                        this.switch_view(ActiveView::Settings, window, cx);
                                    }))
                                    .child("配置密钥"),
                            )
                        }),
                )
            })
            .into_any_element()
    }

    fn render_lexicon_composer(
        &self,
        p: LexPalette,
        is_home: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let busy = self.lexicon_state.busy;
        let focused = self.lexicon_state.input_target == LexiconInputTarget::Question;
        let caret_visible = self.caret_visible();
        let has_text = !self.lexicon_state.question.text.is_empty();
        let can_send = busy || !self.lexicon_state.question.text.trim().is_empty();
        let active_model = self.lexicon_active_model();
        let model = if active_model.is_empty() {
            "未配置模型".to_string()
        } else {
            active_model
        };
        let (before, marked, after) = self.lexicon_state.question.split_for_render();
        let placeholder = if is_home {
            "描述一个现象，或直接问一个陌生的词…"
        } else {
            "继续追问…"
        };

        let chips_row = if self.lexicon_state.refs.is_empty() {
            None
        } else {
            Some(
                div()
                    .mb(px(6.0))
                    .flex()
                    .flex_wrap()
                    .gap(px(5.0))
                    .children(self.lexicon_state.refs.iter().enumerate().map(|(idx, r)| {
                        let icon_path = match r.kind {
                            RefItemKind::Term => "icons/book.svg",
                            RefItemKind::History => "icons/chat.svg",
                            RefItemKind::PastedText => "icons/clipboard.svg",
                            RefItemKind::LocalImage => "icons/image.svg",
                        };
                        let thumb_path = r.image_path.clone().map(PathBuf::from);
                        let is_active = self.lexicon_state.ref_preview_index == Some(idx)
                            || self.lexicon_state.ref_hover_index == Some(idx);
                        let show_bubble = is_active
                            && !self.lexicon_state.ref_picker_open
                            && self.lexicon_state.modal.is_none();
                        let is_pinned = self.lexicon_state.ref_preview_index == Some(idx);
                        let clean_label = {
                            let one_line = r.label.split_whitespace().collect::<Vec<_>>().join(" ");
                            if one_line.chars().count() > 14 {
                                let head: String = one_line.chars().take(13).collect();
                                format!("{head}…")
                            } else {
                                one_line
                            }
                        };
                        let (kind_label, kind_icon) = match r.kind {
                            RefItemKind::Term => ("术语", "icons/book.svg"),
                            RefItemKind::History => ("历史问答", "icons/chat.svg"),
                            RefItemKind::PastedText => ("引用文本", "icons/clipboard.svg"),
                            RefItemKind::LocalImage => ("本地图片", "icons/image.svg"),
                        };
                        let full_title = r.label.split_whitespace().collect::<Vec<_>>().join(" ");
                        let term_badge = r.term.clone().filter(|t| !t.trim().is_empty());
                        let body_text = r.text.trim().to_string();
                        let preview_thumb = r.image_path.clone().map(PathBuf::from);

                        let preview_top = if is_home { px(24.0) } else { px(0.0) };
                        let preview_anchor = if is_home {
                            Anchor::TopLeft
                        } else {
                            Anchor::BottomLeft
                        };
                        let preview_offset = if is_home {
                            point(px(0.0), px(6.0))
                        } else {
                            point(px(0.0), px(-6.0))
                        };
                        let preview_margin = gpui::Edges {
                            top: px(56.0),
                            right: px(12.0),
                            bottom: px(12.0),
                            left: px(12.0),
                        };

                        div()
                            .relative()
                            .when(show_bubble, |wrap| {
                                wrap.child(
                                    div()
                                        .absolute()
                                        .top(preview_top)
                                        .left(px(0.0))
                                        .w(px(0.0))
                                        .h(px(0.0))
                                        .child(deferred(
                                            anchored()
                                                .anchor(preview_anchor)
                                                .offset(preview_offset)
                                                .snap_to_window_with_margin(preview_margin)
                                                .child(
                                                    div()
                                                        .id(("lx-ref-preview-bubble", idx))
                                                        .w(px(380.0))
                                                        .max_h(px(164.0))
                                                        .px(px(12.0))
                                                        .py(px(10.0))
                                                        .rounded(px(9.0))
                                                        .bg(p.foot)
                                                        .border_1()
                                                        .border_color(p.edge)
                                                        .overflow_y_scroll()
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(5.0))
                                                        .on_click(cx.listener(|_, _, _, cx| {
                                                            cx.stop_propagation();
                                                        }))
                                                        .child(
                                                            div()
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(6.0))
                                                                .child(
                                                                    svg()
                                                                        .path(kind_icon)
                                                                        .size(px(12.0))
                                                                        .flex_shrink_0()
                                                                        .text_color(p.sub),
                                                                )
                                                                .child(
                                                                    div()
                                                                        .text_size(px(11.0))
                                                                        .text_color(p.sub)
                                                                        .child(kind_label),
                                                                )
                                                                .when_some(
                                                                    term_badge,
                                                                    |row, term| {
                                                                        row.child(
                                                                            div()
                                                                                .px(px(5.0))
                                                                                .h(px(17.0))
                                                                                .rounded(px(4.0))
                                                                                .bg(p.well)
                                                                                .flex()
                                                                                .items_center()
                                                                                .text_size(px(10.5))
                                                                                .text_color(p.ink)
                                                                                .child(term),
                                                                        )
                                                                    },
                                                                )
                                                                .child(div().flex_1())
                                                                .when(is_pinned, |row| {
                                                                    row.child(
                                                                        div()
                                                                            .id("lx-ref-preview-close")
                                                                            .w(px(18.0))
                                                                            .h(px(18.0))
                                                                            .rounded(px(4.0))
                                                                            .hover(|s| s.bg(p.hover))
                                                                            .flex()
                                                                            .items_center()
                                                                            .justify_center()
                                                                            .text_size(px(12.0))
                                                                            .text_color(p.sub)
                                                                            .cursor_pointer()
                                                                            .on_click(cx.listener(
                                                                                |this, _, _, cx| {
                                                                                    cx.stop_propagation();
                                                                                    this.lexicon_state
                                                                                        .ref_preview_index =
                                                                                        None;
                                                                                    this.lexicon_state
                                                                                        .ref_hover_index =
                                                                                        None;
                                                                                    cx.notify();
                                                                                },
                                                                            ))
                                                                            .child("×"),
                                                                    )
                                                                }),
                                                        )
                                                        .when_some(preview_thumb, |col, tp| {
                                                            col.child(
                                                                img(tp)
                                                                    .max_h(px(96.0))
                                                                    .max_w(px(240.0))
                                                                    .object_fit(ObjectFit::Contain)
                                                                    .rounded(px(5.0)),
                                                            )
                                                        })
                                                        .when(
                                                            !full_title.is_empty()
                                                                && r.kind != RefItemKind::PastedText,
                                                            |col| {
                                                                col.child(
                                                                    div()
                                                                        .text_size(px(12.5))
                                                                        .line_height(px(18.0))
                                                                        .text_color(p.ink)
                                                                        .child(full_title),
                                                                )
                                                            },
                                                        )
                                                        .when(!body_text.is_empty(), |col| {
                                                            col.child(
                                                                div()
                                                                    .text_size(px(12.0))
                                                                    .line_height(px(17.0))
                                                                    .text_color(
                                                                        if r.kind
                                                                            == RefItemKind::PastedText
                                                                        {
                                                                            p.ink
                                                                        } else {
                                                                            p.sub
                                                                        },
                                                                    )
                                                                    .child(body_text),
                                                            )
                                                        }),
                                                ),
                                        )),
                                )
                            })
                            .child(
                                div()
                                    .id(("lx-chip", idx))
                                    .h(px(24.0))
                                    .max_w(px(220.0))
                                    .pl(px(7.0))
                                    .pr(px(4.0))
                                    .rounded(px(5.0))
                                    .bg(if is_active { p.sel } else { p.hover })
                                    .border_1()
                                    .border_color(if is_active {
                                        p.edge
                                    } else {
                                        rgba(0x00000000)
                                    })
                                    .hover(|s| s.bg(p.sel))
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(12.0))
                                    .text_color(if is_active { p.ink } else { p.sub })
                                    .cursor_pointer()
                                    .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                        if *hovered {
                                            this.lexicon_state.ref_hover_index = Some(idx);
                                        } else if this.lexicon_state.ref_hover_index == Some(idx) {
                                            this.lexicon_state.ref_hover_index = None;
                                        }
                                        cx.notify();
                                    }))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        if this.lexicon_state.ref_preview_index == Some(idx) {
                                            this.lexicon_state.ref_preview_index = None;
                                        } else {
                                            this.lexicon_state.ref_preview_index = Some(idx);
                                        }
                                        this.lexicon_focus_target(
                                            LexiconInputTarget::Question,
                                            window,
                                        );
                                        cx.notify();
                                    }))
                                    .child(if let Some(tp) = thumb_path {
                                        img(tp)
                                            .h(px(16.0))
                                            .w(px(22.0))
                                            .object_fit(ObjectFit::Cover)
                                            .rounded(px(3.0))
                                            .into_any_element()
                                    } else {
                                        svg()
                                            .path(icon_path)
                                            .size(px(12.0))
                                            .flex_shrink_0()
                                            .text_color(if is_active { p.ink } else { p.sub })
                                            .into_any_element()
                                    })
                                    .child(
                                        div()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .child(clean_label),
                                    )
                                    .child(
                                        div()
                                            .id(("lx-chip-del", idx))
                                            .w(px(16.0))
                                            .h(px(16.0))
                                            .rounded(px(3.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .hover(|s| s.bg(p.well))
                                            .text_color(p.sub)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                cx.stop_propagation();
                                                if idx < this.lexicon_state.refs.len() {
                                                    this.lexicon_state.refs.remove(idx);
                                                }
                                                this.lexicon_state.ref_preview_index = None;
                                                this.lexicon_state.ref_hover_index = None;
                                                this.lexicon_focus_target(
                                                    LexiconInputTarget::Question,
                                                    window,
                                                );
                                                cx.notify();
                                            }))
                                            .child("×"),
                                    ),
                            )
                    })),
            )
        };

        let box_el = div()
            .id("lx-compose-box")
            .min_w(px(0.0))
            .when(is_home, |el| {
                el.w_full().mb(px(18.0)).px(px(13.0)).py(px(12.0))
            })
            .when(!is_home, |el| {
                el.mx(px(20.0))
                    .mt(px(4.0))
                    .mb(px(12.0))
                    .px(px(11.0))
                    .py(px(8.0))
            })
            .rounded(px(9.0))
            .bg(p.well)
            .border_1()
            .border_color(if focused { p.metal } else { p.edge })
            .flex()
            .flex_col()
            .when_some(chips_row, |el, row| el.child(row))
            .child(
                div()
                    .id("lx-question-input")
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(if is_home { px(56.0) } else { px(26.0) })
                    .max_h(if is_home { px(120.0) } else { px(96.0) })
                    .px(px(4.0))
                    .py(px(2.0))
                    .overflow_y_scroll()
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_state.model_menu_open = false;
                        this.lexicon_state.ref_preview_index = None;
                        if this.lexicon_state.ref_picker_open
                            && this.lexicon_state.ref_mention.is_none()
                        {
                            this.lexicon_close_refs(false, window);
                        }
                        this.lexicon_focus_target(LexiconInputTarget::Question, window);
                        cx.notify();
                    }))
                    .child(if has_text {
                        render_lexicon_wrapped_text(
                            &before,
                            marked.as_deref(),
                            &after,
                            focused && !busy,
                            caret_visible,
                            p.ink,
                            p.accent,
                            if is_home { 15.0 } else { 13.5 },
                            if is_home { 22.0 } else { 20.0 },
                        )
                    } else {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(2.0))
                            .text_size(if is_home { px(15.0) } else { px(13.5) })
                            .line_height(if is_home { px(22.0) } else { px(20.0) })
                            .when(focused && !busy, |el| {
                                el.child(
                                    div()
                                        .w(px(1.5))
                                        .h(px(17.0))
                                        .bg(p.accent)
                                        .opacity(if caret_visible { 1.0 } else { 0.0 }),
                                )
                            })
                            .child(div().text_color(p.sub).child(placeholder))
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    // 独立模型选择按钮
                    .child(
                        div()
                            .id("lx-model-btn")
                            .h(px(26.0))
                            .px(px(6.0))
                            .rounded(px(5.0))
                            .bg(if self.lexicon_state.model_menu_open {
                                p.hover
                            } else {
                                rgba(0x00000000)
                            })
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .text_color(if self.lexicon_state.model_menu_open {
                                p.ink
                            } else {
                                p.sub
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.lexicon_state.busy {
                                    this.lexicon_close_refs(false, window);
                                    this.lexicon_state.model_menu_open =
                                        !this.lexicon_state.model_menu_open;
                                    cx.notify();
                                }
                            }))
                            .child(
                                svg()
                                    .path("icons/sparkles.svg")
                                    .size(px(13.0))
                                    .text_color(p.sub),
                            )
                            .child(SharedString::from(model))
                            .child(
                                svg()
                                    .path("icons/chevron-down.svg")
                                    .size(px(12.0))
                                    .text_color(p.sub),
                            ),
                    )
                    // 分隔竖线：模型选择与引用明确分开
                    .child(div().w(px(1.0)).h(px(14.0)).bg(p.line))
                    // 独立引用按钮
                    .child(
                        div()
                            .id("lx-addref-btn")
                            .h(px(26.0))
                            .px(px(7.0))
                            .rounded(px(5.0))
                            .bg(if self.lexicon_state.ref_picker_open {
                                p.hover
                            } else {
                                rgba(0x00000000)
                            })
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(12.0))
                            .text_color(if self.lexicon_state.ref_picker_open {
                                p.ink
                            } else {
                                p.sub
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.lexicon_state.busy {
                                    if this.lexicon_state.ref_picker_open {
                                        this.lexicon_close_refs(true, window);
                                    } else {
                                        this.lexicon_open_refs(None, window);
                                    }
                                    cx.notify();
                                }
                            }))
                            .child(
                                svg()
                                    .path("icons/plus.svg")
                                    .size(px(13.0))
                                    .text_color(if self.lexicon_state.ref_picker_open {
                                        p.ink
                                    } else {
                                        p.sub
                                    }),
                            )
                            .child("引用")
                            .child(
                                svg()
                                    .path(if self.lexicon_state.ref_picker_open {
                                        "icons/chevron-up.svg"
                                    } else {
                                        "icons/chevron-down.svg"
                                    })
                                    .size(px(11.5))
                                    .text_color(p.sub),
                            ),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(p.sub)
                            .whitespace_nowrap()
                            .child("@ 或 / 引用  Shift+Enter 换行"),
                    )
                    .child(
                        div()
                            .id("lx-send-btn")
                            .h(px(28.0))
                            .px(px(11.0))
                            .rounded(px(5.0))
                            .bg(if can_send { p.metal } else { p.sel })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(if can_send { p.foot } else { p.sub })
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.lexicon_state.busy {
                                    this.lexicon_stop_generation(window, cx);
                                } else {
                                    this.lexicon_submit_question(window, cx);
                                }
                            }))
                            .child(if busy {
                                "停止"
                            } else if is_home {
                                "提问"
                            } else {
                                "追问"
                            })
                            .child(
                                svg()
                                    .path(if busy {
                                        "icons/stop.svg"
                                    } else {
                                        "icons/enter.svg"
                                    })
                                    .size(px(12.5))
                                    .text_color(if can_send { p.foot } else { p.sub }),
                            ),
                    ),
            );

        box_el.into_any_element()
    }

    fn render_lexicon_model_menu(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let models = self.lexicon_available_models();
        let active = self.lexicon_active_model();
        let is_home = self.lexicon_state.page == LexiconPage::Home;

        div()
            .id("lx-model-menu")
            .absolute()
            .left(if is_home { px(52.0) } else { px(28.0) })
            .when(is_home, |el| el.top(px(252.0)))
            .when(!is_home, |el| el.bottom(px(56.0)))
            .w(px(210.0))
            .max_h(px(220.0))
            .overflow_y_scroll()
            .p(px(5.0))
            .rounded(px(8.0))
            .bg(p.picker_bg)
            .border_1()
            .border_color(p.edge)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .when(models.is_empty(), |el| {
                el.child(
                    div()
                        .px(px(8.0))
                        .py(px(6.0))
                        .text_size(px(11.5))
                        .text_color(p.sub)
                        .child("请前往「设置 → 术语簿」添加或刷新模型"),
                )
            })
            .children(models.into_iter().enumerate().map(|(idx, m)| {
                let is_sel = m == active;
                let m_click = m.clone();
                div()
                    .id(("lx-model-opt", idx))
                    .h(px(28.0))
                    .flex_shrink_0()
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if is_sel { p.sel } else { rgba(0x00000000) })
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(12.0))
                    .text_color(if is_sel { p.ink } else { p.sub })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.lexicon_state.model_menu_open = false;
                        this.set_lexicon_default_model(&m_click, cx);
                        this.lexicon_focus_target(LexiconInputTarget::Question, window);
                    }))
                    .child(SharedString::from(m))
                    .when(is_sel, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(12.0))
                                .text_color(p.accent),
                        )
                    })
            }))
            .into_any_element()
    }

    fn render_lexicon_ref_picker(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let is_home = self.lexicon_state.page == LexiconPage::Home;
        let is_paste = self.lexicon_state.ref_paste_mode;

        let container = div()
            .id("lx-picker")
            .absolute()
            .left(if is_home { px(140.0) } else { px(120.0) })
            .when(is_home, |el| el.top(px(252.0)))
            .when(!is_home, |el| el.bottom(px(58.0)))
            .w(px(316.0))
            .rounded(px(10.0))
            .bg(p.picker_bg)
            .border_1()
            .border_color(p.edge)
            .overflow_hidden()
            .flex()
            .flex_col();

        if is_paste {
            let (pb, pm, pa) = self.lexicon_state.ref_paste.split_for_render();
            let has_paste = !self.lexicon_state.ref_paste.text.is_empty();
            let can_confirm = !self.lexicon_state.ref_paste.text.trim().is_empty();
            let focused = self.lexicon_state.input_target == LexiconInputTarget::RefPaste;
            let caret_visible = self.caret_visible();
            return container
                .p(px(10.0))
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .id("lx-quote-back")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(5.0))
                                .hover(|s| s.bg(p.hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.lexicon_state.ref_paste_mode = false;
                                    this.lexicon_focus_target(
                                        LexiconInputTarget::RefSearch,
                                        window,
                                    );
                                    this.refresh_lexicon_ref_picks(false);
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/arrow-left.svg")
                                        .size(px(13.0))
                                        .text_color(p.ink),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.ink)
                                .child("粘贴文字"),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .id("lx-quote-read-clip")
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .hover(|s| s.bg(p.hover))
                                .text_size(px(11.0))
                                .text_color(p.sub)
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Ok(Some(txt)) =
                                        this.runtime.platform.read_clipboard_text()
                                        && !txt.trim().is_empty()
                                    {
                                        this.lexicon_state.ref_paste.set_text(txt);
                                        this.lexicon_focus_target(
                                            LexiconInputTarget::RefPaste,
                                            window,
                                        );
                                        cx.notify();
                                    }
                                }))
                                .child("读剪贴板"),
                        ),
                )
                .child(
                    div()
                        .id("lx-quote-input")
                        .w_full()
                        .min_w(px(0.0))
                        .h(px(86.0))
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(p.well)
                        .border_1()
                        .border_color(if focused { p.accent } else { p.line })
                        .overflow_y_scroll()
                        .cursor_text()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.lexicon_focus_target(LexiconInputTarget::RefPaste, window);
                            cx.notify();
                        }))
                        .child(if has_paste {
                            render_lexicon_wrapped_text(
                                &pb,
                                pm.as_deref(),
                                &pa,
                                focused,
                                caret_visible,
                                p.ink,
                                p.accent,
                                12.5,
                                18.0,
                            )
                        } else {
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.0))
                                .text_size(px(12.5))
                                .when(focused, |el| {
                                    el.child(
                                        div()
                                            .w(px(1.5))
                                            .h(px(15.0))
                                            .bg(p.accent)
                                            .opacity(if caret_visible { 1.0 } else { 0.0 }),
                                    )
                                })
                                .child(div().text_color(p.sub).child("粘贴设计说明、需求片段…"))
                                .into_any_element()
                        }),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id("lx-quote-confirm")
                                .h(px(28.0))
                                .px(px(11.0))
                                .rounded(px(5.0))
                                .bg(if can_confirm { p.metal } else { p.sel })
                                .flex()
                                .items_center()
                                .text_size(px(12.0))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(if can_confirm { p.foot } else { p.sub })
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let txt = this.lexicon_state.ref_paste.text.clone();
                                    if let Some(r) = LexiconRef::from_pasted_text(&txt) {
                                        this.lexicon_attach_ref(r, window, cx);
                                    }
                                }))
                                .child("引用文字"),
                        ),
                )
                .into_any_element();
        }

        // 搜索优先主面板
        let search_focused = self.lexicon_state.input_target == LexiconInputTarget::RefSearch;
        let caret_visible = self.caret_visible();
        let has_ref_q = !self.lexicon_state.ref_search.text.is_empty();
        let (rb, rm, ra) = self.lexicon_state.ref_search.split_for_render();
        let picks = &self.lexicon_state.ref_picks;
        let viewport_h = self.lexicon_ref_viewport_height();
        let scrollbar = compute_scrollbar_metrics(
            picks.len(),
            REF_ROW_HEIGHT,
            viewport_h,
            self.lexicon_state.ref_scroll_top,
        );
        let scope = self.lexicon_state.ref_scope;

        let scope_tab = |id: &'static str, target: RefScope, label: &'static str| {
            let active = scope == target;
            div()
                .id(id)
                .h(px(24.0))
                .px(px(8.0))
                .rounded(px(5.0))
                .bg(if active { p.soft } else { rgba(0x00000000) })
                .hover(|s| s.bg(if active { p.soft } else { p.hover }))
                .flex()
                .items_center()
                .text_size(px(11.5))
                .text_color(if active { p.accent } else { p.sub })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.lexicon_state.ref_scope = target;
                    this.refresh_lexicon_ref_picks(true);
                    if this.lexicon_state.ref_mention.is_none() {
                        this.lexicon_focus_target(LexiconInputTarget::RefSearch, window);
                    }
                    cx.notify();
                }))
                .child(label)
        };

        let view_entity = cx.entity().clone();
        let track_bounds_hook = canvas(
            move |bounds, _, cx| {
                view_entity.update(cx, |this, _| {
                    this.lexicon_state.ref_track_bounds = bounds;
                });
                bounds
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        container
            // 顶部搜索框（点引用自动聚焦此处）
            .child(
                div()
                    .id("lx-refsearch-bar")
                    .h(px(37.0))
                    .px(px(12.0))
                    .border_b_1()
                    .border_color(p.line)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .cursor_text()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_state.ref_mention = None;
                        this.lexicon_focus_target(LexiconInputTarget::RefSearch, window);
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path("icons/search.svg")
                            .size(px(14.5))
                            .flex_shrink_0()
                            .text_color(if search_focused { p.accent } else { p.sub }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .text_size(px(13.0))
                            .child(if has_ref_q {
                                div()
                                    .flex()
                                    .items_center()
                                    .text_color(p.ink)
                                    .child(SharedString::from(rb))
                                    .when_some(rm, |el, mk| {
                                        el.child(
                                            div()
                                                .border_b_1()
                                                .border_color(p.accent)
                                                .text_color(p.accent)
                                                .child(SharedString::from(mk)),
                                        )
                                    })
                                    .when(search_focused, |el| {
                                        el.child(
                                            div()
                                                .w(px(1.5))
                                                .h(px(15.0))
                                                .bg(p.accent)
                                                .opacity(if caret_visible { 1.0 } else { 0.0 }),
                                        )
                                    })
                                    .child(SharedString::from(ra))
                            } else {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .when(search_focused, |el| {
                                        el.child(
                                            div()
                                                .w(px(1.5))
                                                .h(px(15.0))
                                                .bg(p.accent)
                                                .opacity(if caret_visible { 1.0 } else { 0.0 }),
                                        )
                                    })
                                    .child(
                                        div()
                                            .text_color(p.sub)
                                            .whitespace_nowrap()
                                            .child("搜索术语或历史问答"),
                                    )
                            }),
                    )
                    .child(if has_ref_q {
                        div()
                            .id("lx-refclear")
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(4.0))
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.0))
                            .text_color(p.sub)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lexicon_state.ref_search.clear();
                                this.lexicon_state.ref_mention = None;
                                this.refresh_lexicon_ref_picks(true);
                                this.lexicon_focus_target(LexiconInputTarget::RefSearch, window);
                                cx.notify();
                            }))
                            .child("×")
                            .into_any_element()
                    } else {
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(p.line)
                            .text_size(px(10.0))
                            .text_color(p.sub)
                            .child("esc")
                            .into_any_element()
                    }),
            )
            // 范围栏（空搜时只显示「相关术语」/「最近问答」小标题；输入后展开全部/术语/历史问答；右侧常驻粘贴文字与本地图片）
            .child(
                div()
                    .px(px(7.0))
                    .pt(px(4.0))
                    .pb(px(2.0))
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .when_some(self.lexicon_state.ref_suggest_heading, |row, heading| {
                        row.child(
                            div()
                                .pl(px(6.0))
                                .text_size(px(11.0))
                                .text_color(p.sub)
                                .child(heading),
                        )
                    })
                    .when(self.lexicon_state.ref_show_scope_tabs, |row| {
                        row.child(scope_tab("lx-scope-all", RefScope::All, "全部"))
                            .child(scope_tab("lx-scope-term", RefScope::Terms, "术语"))
                            .child(scope_tab("lx-scope-hist", RefScope::History, "历史问答"))
                    })
                    .child(div().flex_1())
                    .child(
                        div()
                            .id("lx-ref-paste-btn")
                            .w(px(27.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lexicon_state.ref_paste_mode = true;
                                this.lexicon_focus_target(LexiconInputTarget::RefPaste, window);
                                cx.notify();
                            }))
                            .child(
                                svg()
                                    .path("icons/clipboard.svg")
                                    .size(px(14.0))
                                    .text_color(p.sub),
                            ),
                    )
                    .child(
                        div()
                            .id("lx-ref-img-btn")
                            .w(px(27.0))
                            .h(px(25.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lexicon_pick_local_image(window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/image.svg")
                                    .size(px(14.5))
                                    .text_color(p.sub),
                            ),
                    ),
            )
            // 候选列表 + 溢出专属 16px 滚动条（平时 4px、悬停/拖动 10px、文字零跳动）
            .child(if picks.is_empty() {
                div()
                    .py(px(20.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(p.sub)
                    .child(if has_ref_q {
                        "没有匹配的引用"
                    } else {
                        "暂无可引用术语或问答，可点右上角粘贴文字或添加图片"
                    })
                    .into_any_element()
            } else {
                let is_sb_active = self.lexicon_state.ref_scrollbar_hovered
                    || self.lexicon_state.ref_scrollbar_dragging.is_some();
                let thumb_w = if is_sb_active {
                    REF_SCROLLBAR_ACTIVE_WIDTH
                } else {
                    REF_SCROLLBAR_IDLE_WIDTH
                };
                let thumb_left = (REF_SCROLLBAR_HIT_WIDTH - thumb_w) * 0.5;

                let scroll_top = self.lexicon_state.ref_scroll_top;
                div()
                    .mx(px(5.0))
                    .mb(px(4.0))
                    .h(px(viewport_h))
                    .flex()
                    .items_stretch()
                    .child(
                        div()
                            .id("lx-choices-viewport")
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(viewport_h))
                            .overflow_hidden()
                            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                                cx.stop_propagation();
                                let delta_y = match ev.delta {
                                    gpui::ScrollDelta::Lines(pt) => -pt.y * 28.0,
                                    gpui::ScrollDelta::Pixels(pt) => -f32::from(pt.y),
                                };
                                let next = this.lexicon_state.ref_scroll_top + delta_y;
                                this.lexicon_sync_ref_scroll(next);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w_full()
                                    .mt(px(-scroll_top))
                                    .flex()
                                    .flex_col()
                                    .children(picks.iter().enumerate().map(|(idx, cand)| {
                                        let is_sel = self.lexicon_state.ref_cursor == Some(idx);
                                        let icon_path = match cand.item.kind {
                                            RefItemKind::Term => "icons/book.svg",
                                            RefItemKind::History => "icons/chat.svg",
                                            RefItemKind::PastedText => "icons/clipboard.svg",
                                            RefItemKind::LocalImage => "icons/image.svg",
                                        };
                                        let item_clone = cand.item.clone();
                                        div()
                                            .id(("lx-pick", idx))
                                            .h(px(REF_ROW_HEIGHT))
                                            .flex_shrink_0()
                                            .px(px(8.0))
                                            .rounded(px(5.0))
                                            .bg(if is_sel { p.sel } else { rgba(0x00000000) })
                                            .hover(|s| s.bg(p.hover))
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.lexicon_attach_ref(
                                                    item_clone.clone(),
                                                    window,
                                                    cx,
                                                );
                                            }))
                                            .child(
                                                svg()
                                                    .path(icon_path)
                                                    .size(px(13.0))
                                                    .flex_shrink_0()
                                                    .text_color(if is_sel {
                                                        p.accent
                                                    } else {
                                                        p.sub
                                                    }),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .text_size(px(12.5))
                                                    .text_color(p.ink)
                                                    .child(
                                                        cand.item
                                                            .label
                                                            .split_whitespace()
                                                            .collect::<Vec<_>>()
                                                            .join(" "),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .max_w(px(120.0))
                                                    .overflow_hidden()
                                                    .text_size(px(11.0))
                                                    .text_color(p.sub)
                                                    .whitespace_nowrap()
                                                    .child(
                                                        cand.meta
                                                            .split_whitespace()
                                                            .collect::<Vec<_>>()
                                                            .join(" "),
                                                    ),
                                            )
                                    })),
                            ),
                    )
                    .when_some(scrollbar, |row, metrics| {
                        row.child(
                            div()
                                .id("lx-ref-scrollbar")
                                .relative()
                                .w(px(REF_SCROLLBAR_HIT_WIDTH))
                                .h(px(viewport_h))
                                .flex_shrink_0()
                                .cursor_pointer()
                                .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                    if this.lexicon_state.ref_scrollbar_hovered != *hovered {
                                        this.lexicon_state.ref_scrollbar_hovered = *hovered;
                                        cx.notify();
                                    }
                                }))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                        let track_top =
                                            f32::from(this.lexicon_state.ref_track_bounds.origin.y);
                                        let local_y = f32::from(ev.position.y) - track_top;
                                        let on_thumb = local_y >= metrics.thumb_top
                                            && local_y <= metrics.thumb_top + metrics.thumb_height;
                                        if !on_thumb {
                                            let desired_top = local_y - metrics.thumb_height * 0.5;
                                            let next_scroll =
                                                scroll_top_from_thumb_y(metrics, desired_top);
                                            this.lexicon_sync_ref_scroll(next_scroll);
                                        }
                                        this.lexicon_state.ref_scrollbar_dragging = Some((
                                            f32::from(ev.position.y),
                                            this.lexicon_state.ref_scroll_top,
                                        ));
                                        cx.notify();
                                    }),
                                )
                                .child(track_bounds_hook)
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(thumb_left))
                                        .top(px(metrics.thumb_top))
                                        .w(px(thumb_w))
                                        .h(px(metrics.thumb_height))
                                        .rounded(px(thumb_w * 0.5))
                                        .bg(if is_sb_active {
                                            p.thumb_active
                                        } else {
                                            p.thumb_idle
                                        }),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_lexicon_chat(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = &self.lexicon_state.active_thread else {
            return self.render_lexicon_home(p, cx);
        };
        let total = thread.turns.len();
        let thread_id = thread.id.clone();

        let mut list = div()
            .id("lx-chat-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.lexicon_state.chat_scroll_handle)
            .flex()
            .flex_col();

        for (idx, turn) in thread.turns.iter().enumerate() {
            let is_last = idx + 1 == total;
            if is_last {
                list = list.child(
                    div()
                        .px(px(26.0))
                        .pt(px(12.0))
                        .pb(px(10.0))
                        .flex()
                        .flex_col()
                        .child(self.render_lexicon_turn(p, &thread_id, turn, idx, true, cx)),
                );
            } else {
                let expanded = self.lexicon_state.expanded_past_turns.contains(&turn.id);
                let tid_toggle = turn.id.clone();
                list = list.child(
                    div()
                        .border_b_1()
                        .border_color(p.line)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(("lx-past-sum", idx))
                                .min_h(px(30.0))
                                .px(px(26.0))
                                .py(px(4.0))
                                .hover(|s| s.bg(p.hover))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !this.lexicon_state.expanded_past_turns.remove(&tid_toggle) {
                                        this.lexicon_state
                                            .expanded_past_turns
                                            .insert(tid_toggle.clone());
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path(if expanded {
                                            "icons/chevron-down.svg"
                                        } else {
                                            "icons/chevron-right.svg"
                                        })
                                        .size(px(12.5))
                                        .flex_shrink_0()
                                        .text_color(p.sub),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_size(px(12.0))
                                        .text_color(if expanded { p.ink } else { p.sub })
                                        .child(turn.q.clone()),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(px(11.0))
                                        .text_color(p.sub)
                                        .child(format!("第 {} 轮", idx + 1)),
                                ),
                        )
                        .when(expanded, |el| {
                            el.child(
                                div()
                                    .px(px(26.0))
                                    .pb(px(12.0))
                                    .child(self.render_lexicon_turn(
                                        p, &thread_id, turn, idx, false, cx,
                                    )),
                            )
                        }),
                );
            }
        }

        list.into_any_element()
    }

    fn render_lexicon_turn(
        &self,
        p: LexPalette,
        thread_id: &str,
        turn: &LexiconTurn,
        turn_idx: usize,
        show_user_bubble: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let user_bubble = if show_user_bubble {
            Some(
                div()
                    .mb(px(12.0))
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .max_w(px(540.0))
                            .px(px(11.0))
                            .py(px(5.5))
                            .rounded(px(8.0))
                            .bg(p.sel)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .when(!turn.refs.is_empty(), |el| {
                                el.child(div().flex().flex_wrap().gap(px(6.0)).children(
                                    turn.refs.iter().enumerate().map(|(r_idx, r)| {
                                        let r_clone = r.clone();
                                        let icon_path = match r.kind {
                                            RefItemKind::Term => "icons/book.svg",
                                            RefItemKind::History => "icons/chat.svg",
                                            RefItemKind::PastedText => "icons/clipboard.svg",
                                            RefItemKind::LocalImage => "icons/image.svg",
                                        };
                                        let thumb = r.image_path.clone().map(PathBuf::from);
                                        div()
                                            .id(("lx-cit", turn_idx * 100 + r_idx))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(11.0))
                                            .text_color(p.sub)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.lexicon_state.modal =
                                                    Some(LexiconModal::Citation(r_clone.clone()));
                                                this.lexicon_focus_target(
                                                    LexiconInputTarget::None,
                                                    window,
                                                );
                                                cx.notify();
                                            }))
                                            .child(if let Some(tp) = thumb {
                                                img(tp)
                                                    .h(px(16.0))
                                                    .w(px(22.0))
                                                    .object_fit(ObjectFit::Cover)
                                                    .rounded(px(3.0))
                                                    .into_any_element()
                                            } else {
                                                svg()
                                                    .path(icon_path)
                                                    .size(px(11.0))
                                                    .text_color(p.sub)
                                                    .into_any_element()
                                            })
                                            .child(r.label.clone())
                                    }),
                                ))
                            })
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(19.0))
                                    .text_color(p.ink)
                                    .child(turn.q.clone()),
                            ),
                    ),
            )
        } else {
            None
        };

        let Some(result) = &turn.result else {
            return div()
                .flex()
                .flex_col()
                .when_some(user_bubble, |el, b| el.child(b))
                .child(
                    div()
                        .py(px(12.0))
                        .flex()
                        .flex_col()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .text_size(px(12.0))
                                .text_color(p.sub)
                                .child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded_full()
                                        .bg(p.metal)
                                        .with_animation(
                                            ("lx-wait-dot", turn_idx),
                                            Animation::new(Duration::from_millis(1150))
                                                .repeat()
                                                .with_easing(bounce(ease_in_out)),
                                            |el, v| el.opacity(0.25 + 0.75 * v),
                                        ),
                                )
                                .child("正在整理词条…"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(12.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.0))
                                        .child(
                                            div()
                                                .w(px(34.0))
                                                .h(px(34.0))
                                                .rounded(px(10.0))
                                                .bg(p.hover),
                                        )
                                        .child(
                                            div()
                                                .w(px(128.0))
                                                .h(px(20.0))
                                                .rounded(px(5.0))
                                                .bg(p.hover),
                                        )
                                        .child(
                                            div()
                                                .w(px(74.0))
                                                .h(px(12.0))
                                                .rounded(px(4.0))
                                                .bg(p.hover),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .w_full()
                                                .h(px(12.0))
                                                .rounded(px(5.0))
                                                .bg(p.hover),
                                        )
                                        .child(
                                            div()
                                                .w(relative(0.68))
                                                .h(px(12.0))
                                                .rounded(px(5.0))
                                                .bg(p.hover),
                                        ),
                                )
                                .with_animation(
                                    ("lx-wait-skeleton", turn_idx),
                                    Animation::new(Duration::from_millis(1200))
                                        .repeat()
                                        .with_easing(bounce(ease_in_out)),
                                    |el, v| el.opacity(0.35 + 0.55 * v),
                                ),
                        ),
                )
                .into_any_element();
        };

        let is_fresh_reveal =
            self.lexicon_state.fresh_reveal_turn_id.as_deref() == Some(turn.id.as_str());
        let reveal_epoch = self.lexicon_state.fresh_reveal_epoch;

        match result {
            LexiconTurnResult::Clarify { question, choices } => {
                let clarify_card = div()
                    .py(px(12.0))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.sub)
                            .child("先确认一下细节"),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .whitespace_normal()
                            .text_size(px(14.0))
                            .line_height(px(22.5))
                            .text_color(p.ink)
                            .child(question.clone()),
                    )
                    .when(!choices.is_empty(), |col| {
                        col.child(
                            div()
                                .mt(px(4.0))
                                .pt(px(10.0))
                                .border_t_1()
                                .border_color(p.line)
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.0))
                                .children(choices.iter().enumerate().map(|(c_idx, choice)| {
                                    let next_q = choice.question.clone();
                                    div()
                                        .id(("lx-clarify", turn_idx * 10 + c_idx))
                                        .px(px(9.0))
                                        .py(px(4.5))
                                        .rounded(px(6.0))
                                        .bg(p.well)
                                        .hover(|s| s.bg(p.sel))
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(px(12.0))
                                        .text_color(p.ink)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.lexicon_submit_question_text(
                                                next_q.clone(),
                                                window,
                                                cx,
                                            );
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/follow.svg")
                                                .size(px(11.5))
                                                .text_color(p.sub),
                                        )
                                        .child(choice.label.clone())
                                })),
                        )
                    });

                let clarify_el: AnyElement = if is_fresh_reveal {
                    clarify_card
                        .with_animation(
                            ("lx-clarify-enter", reveal_epoch),
                            Animation::new(Duration::from_millis(220))
                                .with_easing(ease_out_quint()),
                            |el, v| el.opacity(v).mt(px((1.0 - v) * 6.0)),
                        )
                        .into_any_element()
                } else {
                    clarify_card.into_any_element()
                };

                return div()
                    .flex()
                    .flex_col()
                    .when_some(user_bubble, |el, b| el.child(b))
                    .child(clarify_el)
                    .into_any_element();
            }
            LexiconTurnResult::Answer(ans) => {
                let follow_ups: Vec<String> = ans
                    .next_terms
                    .iter()
                    .map(|nt| nt.question.trim())
                    .filter(|q| !q.is_empty())
                    .take(2)
                    .map(str::to_string)
                    .collect();

                let mut deduped_related: Vec<&LexiconAnswer> = Vec::new();
                for cand in &ans.related_terms {
                    if terms_match_identity(
                        &ans.term_zh,
                        &ans.term_en,
                        &cand.term_zh,
                        &cand.term_en,
                    ) {
                        continue;
                    }
                    if deduped_related.iter().any(|seen| {
                        terms_match_identity(
                            &seen.term_zh,
                            &seen.term_en,
                            &cand.term_zh,
                            &cand.term_en,
                        )
                    }) {
                        continue;
                    }
                    deduped_related.push(cand);
                }

                let mut body = div()
                    .py(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(18.0))
                    .child(self.render_lexicon_term_card(
                        p,
                        thread_id,
                        turn,
                        ans,
                        turn_idx,
                        0,
                        is_fresh_reveal.then_some(reveal_epoch),
                        cx,
                    ));

                if !deduped_related.is_empty() {
                    let mut related_group = div()
                        .pt(px(16.0))
                        .border_t_1()
                        .border_color(p.line)
                        .flex()
                        .flex_col()
                        .gap(px(18.0));

                    for (rel_idx, card_ans) in deduped_related.into_iter().enumerate() {
                        let card_el = self.render_lexicon_term_card(
                            p,
                            thread_id,
                            turn,
                            card_ans,
                            turn_idx,
                            rel_idx + 1,
                            None,
                            cx,
                        );
                        if rel_idx == 0 {
                            related_group = related_group.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(10.0))
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(p.sub)
                                            .child("相关概念"),
                                    )
                                    .child(card_el),
                            );
                        } else {
                            related_group = related_group.child(card_el);
                        }
                    }

                    if is_fresh_reveal {
                        body = body.child(related_group.with_animation(
                            ("lx-rev-related", reveal_epoch),
                            Animation::new(Duration::from_millis(340)),
                            |el, t| {
                                let e = stagger_ease_out(t, 0.30, 0.70);
                                el.opacity(e).mt(px((1.0 - e) * 5.0))
                            },
                        ));
                    } else {
                        body = body.child(related_group);
                    }
                }

                body = body.when(!follow_ups.is_empty(), |card| {
                    let follow_el = div()
                        .pt(px(12.0))
                        .border_t_1()
                        .border_color(p.line)
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap(px(2.0))
                        .children(follow_ups.into_iter().enumerate().map(|(n_idx, next_q)| {
                            let label = next_q.clone();
                            div()
                                .id(("lx-follow", turn_idx * 10 + n_idx))
                                .ml(px(-8.0))
                                .px(px(8.0))
                                .py(px(4.5))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(p.hover).text_color(p.ink))
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.0))
                                .line_height(px(18.5))
                                .text_color(p.sub)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.lexicon_submit_question_text(
                                        next_q.clone(),
                                        window,
                                        cx,
                                    );
                                }))
                                .child(
                                    svg()
                                        .path("icons/follow.svg")
                                        .size(px(11.5))
                                        .flex_shrink_0()
                                        .text_color(p.sub),
                                )
                                .child(label)
                        }));

                    if is_fresh_reveal {
                        card.child(follow_el.with_animation(
                            ("lx-rev-follow", reveal_epoch),
                            Animation::new(Duration::from_millis(340)),
                            |el, t| {
                                let e = stagger_ease_out(t, 0.34, 0.66);
                                el.opacity(e).mt(px((1.0 - e) * 4.0))
                            },
                        ))
                    } else {
                        card.child(follow_el)
                    }
                });

                div()
                    .flex()
                    .flex_col()
                    .when_some(user_bubble, |el, b| el.child(b))
                    .child(body)
                    .into_any_element()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render_lexicon_term_card(
        &self,
        p: LexPalette,
        thread_id: &str,
        turn: &LexiconTurn,
        card_ans: &LexiconAnswer,
        turn_idx: usize,
        term_idx: usize,
        reveal_epoch: Option<u64>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_primary = term_idx == 0;
        let card_key = turn_idx * 100 + term_idx;
        let matched_archived = self
            .runtime
            .lexicon
            .find_matching_archived(&card_ans.term_zh, &card_ans.term_en);
        let linked = matched_archived.is_some();
        let detail_target_term = matched_archived
            .as_ref()
            .map(|e| e.term_zh.clone())
            .unwrap_or_else(|| card_ans.term_zh.clone());
        let just_linked_epoch = self
            .lexicon_state
            .just_linked_card
            .filter(|(k, _)| *k == card_key)
            .map(|(_, ep)| ep);
        let tid_for_link = thread_id.to_string();
        let turn_for_link = turn.clone();
        let ans_for_link = card_ans.standalone();
        let clean_en = card_ans.term_en.trim().to_string();
        let has_en = !clean_en.is_empty();

        let slider_target = match &card_ans.anchor {
            LexiconAnchor::Visual { effect } => Some(SliderTarget::ChatTurn {
                thread_id: thread_id.to_string(),
                turn_id: turn.id.clone(),
                effect: *effect,
            }),
            _ => None,
        };

        let (stamp_bg, stamp_icon) = domain_stamp_style(&card_ans.path[0]);
        let detail_key = format!("{}:{term_idx}", turn.id);
        let detail_expanded = self
            .lexicon_state
            .expanded_term_details
            .contains(&detail_key);

        let ambiguity_note = card_ans
            .ambiguity_note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut more_rows: Vec<(&'static str, String, String)> = card_ans
            .lens
            .iter()
            .filter(|pt| !pt.text.trim().is_empty())
            .map(|pt| {
                (
                    "icons/eye.svg",
                    pt.label.trim().to_string(),
                    pt.text.trim().to_string(),
                )
            })
            .collect();
        let confusable_text = card_ans.confusable.trim();
        if !confusable_text.is_empty() {
            more_rows.push(("icons/split.svg", "怎么分辨".into(), confusable_text.to_string()));
        }
        if let Some(note) = ambiguity_note {
            more_rows.push(("icons/info.svg", "其他含义".into(), note));
        }

        let title_size = if is_primary { px(21.0) } else { px(19.0) };
        let title_line_h = if is_primary { px(28.0) } else { px(26.0) };
        let title_weight = if is_primary {
            gpui::FontWeight::BOLD
        } else {
            gpui::FontWeight::SEMIBOLD
        };
        let en_size = if is_primary { px(12.5) } else { px(11.5) };
        let en_line_h = if is_primary { px(18.0) } else { px(17.0) };
        let body_size = if is_primary { px(13.5) } else { px(13.0) };
        let body_line_h = if is_primary { px(23.0) } else { px(22.0) };

        let more_summary = more_rows
            .iter()
            .map(|(_, label, _)| label.as_str())
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join(" · ");

        let action_btn: AnyElement = if linked {
            let base_btn = div()
                .id(("lx-linked", card_key))
                .flex_shrink_0()
                .h(px(26.0))
                .px(px(9.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(p.line)
                .hover(|s| s.bg(p.hover).text_color(p.ink))
                .flex()
                .items_center()
                .gap(px(4.5))
                .text_size(px(11.5))
                .text_color(p.sub)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.lexicon_open_detail(detail_target_term.clone(), window, cx);
                }));

            if let Some(anim_ep) = just_linked_epoch {
                let clear_bg = rgba(0x00000000);
                base_btn
                    .child(
                        svg()
                            .path("icons/check.svg")
                            .size(px(12.5))
                            .text_color(p.accent)
                            .with_animation(
                                ("lx-link-chk", anim_ep),
                                Animation::new(Duration::from_millis(220))
                                    .with_easing(ease_out_quint()),
                                |el, v| el.opacity(0.25 + 0.75 * v).mt(px((1.0 - v) * 2.5)),
                            ),
                    )
                    .child("已存词库")
                    .with_animation(
                        ("lx-link-pulse", anim_ep),
                        Animation::new(Duration::from_millis(480)),
                        move |el, t| {
                            let pulse = if t < 0.22 {
                                t / 0.22
                            } else {
                                (1.0 - (t - 0.22) / 0.78).powi(2)
                            };
                            el.bg(lerp_rgba(clear_bg, p.soft, pulse))
                                .border_color(lerp_rgba(p.line, p.accent, pulse * 0.85))
                                .text_color(lerp_rgba(p.sub, p.accent, pulse * 0.9))
                        },
                    )
                    .into_any_element()
            } else {
                base_btn
                    .child(
                        svg()
                            .path("icons/check.svg")
                            .size(px(12.5))
                            .text_color(p.accent),
                    )
                    .child("已存词库")
                    .into_any_element()
            }
        } else {
            div()
                .id(("lx-link-btn", card_key))
                .flex_shrink_0()
                .h(px(26.0))
                .px(px(9.0))
                .rounded(px(6.0))
                .bg(p.well)
                .border_1()
                .border_color(p.line)
                .hover(|s| s.bg(p.hover).text_color(p.ink))
                .flex()
                .items_center()
                .gap(px(4.5))
                .text_size(px(11.5))
                .text_color(p.sub)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.lexicon_quick_link_card(
                        card_key,
                        tid_for_link.clone(),
                        turn_for_link.clone(),
                        ans_for_link.clone(),
                        cx,
                    );
                }))
                .child(
                    svg()
                        .path("icons/bookmark.svg")
                        .size(px(12.5))
                        .text_color(p.sub),
                )
                .child("存进词库")
                .into_any_element()
        };

        let head_block = div()
            .flex()
            .flex_col()
            .gap(if is_primary { px(12.0) } else { px(10.0) })
            .child(
                div()
                    .min_h(px(34.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded(px(10.0))
                                    .bg(stamp_bg)
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(stamp_icon)
                                            .size(px(18.0))
                                            .text_color(rgba(0x181924ff)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .items_baseline()
                                    .flex_wrap()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .when(has_en, |el| el.mr(px(10.0)))
                                            .text_size(title_size)
                                            .line_height(title_line_h)
                                            .font_weight(title_weight)
                                            .text_color(p.ink)
                                            .child(card_ans.term_zh.clone()),
                                    )
                                    .when(has_en, |row| {
                                        row.child(
                                            div()
                                                .min_w(px(0.0))
                                                .text_size(en_size)
                                                .line_height(en_line_h)
                                                .text_color(p.sub)
                                                .child(clean_en),
                                        )
                                    }),
                            ),
                    )
                    .child(action_btn),
            )
            .child(
                div()
                    .w_full()
                    .min_w(px(0.0))
                    .whitespace_normal()
                    .text_size(body_size)
                    .line_height(body_line_h)
                    .text_color(p.ink)
                    .child(card_ans.one_liner.clone()),
            );

        let head_el: AnyElement = if let Some(ep) = reveal_epoch {
            head_block
                .with_animation(
                    ("lx-rev-head", ep * 10 + term_idx as u64),
                    Animation::new(Duration::from_millis(220)).with_easing(ease_out_quint()),
                    |el, v| el.opacity(v).mt(px((1.0 - v) * 6.0)),
                )
                .into_any_element()
        } else {
            head_block.into_any_element()
        };

        let anchor_opt = self.render_lexicon_anchor(
            p,
            &card_ans.anchor,
            turn.tune,
            slider_target,
            card_key,
            cx,
        );
        let prompt_opt = self.render_lexicon_ai_prompt_box(
            ("lx-ai-prompt-copy", card_key),
            &card_ans.ai_prompt,
            p,
            cx,
        );
        let has_extras = anchor_opt.is_some() || prompt_opt.is_some() || !more_rows.is_empty();

        let mut extras_col = div().flex().flex_col().gap(px(14.0));
        if let Some(anchor_el) = anchor_opt {
            extras_col = extras_col.child(anchor_el);
        }
        if let Some(prompt_el) = prompt_opt {
            extras_col = extras_col.child(prompt_el);
        }
        if !more_rows.is_empty() {
            let mut section = div()
                .pt(px(8.0))
                .border_t_1()
                .border_color(p.line)
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(("lx-more-toggle", card_key))
                        .ml(px(-6.0))
                        .px(px(6.0))
                        .min_h(px(28.0))
                        .rounded(px(6.0))
                        .hover(|s| s.bg(p.hover))
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !this
                                .lexicon_state
                                .expanded_term_details
                                .remove(&detail_key)
                            {
                                this.lexicon_state
                                    .expanded_term_details
                                    .insert(detail_key.clone());
                            }
                            cx.notify();
                        }))
                        .child(
                            svg()
                                .path(if detail_expanded {
                                    "icons/chevron-down.svg"
                                } else {
                                    "icons/chevron-right.svg"
                                })
                                .size(px(13.0))
                                .flex_shrink_0()
                                .text_color(p.sub),
                        )
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(p.sub)
                                .whitespace_nowrap()
                                .child("更多说明"),
                        )
                        .when(!detail_expanded && !more_summary.is_empty(), |row| {
                            row.child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(p.sub)
                                    .opacity(0.85)
                                    .child(more_summary),
                            )
                        }),
                );

            if detail_expanded {
                let mut list = div()
                    .pl(px(4.0))
                    .pt(px(8.0))
                    .pb(px(2.0))
                    .flex()
                    .flex_col()
                    .gap(px(11.0));
                for (icon_path, label, body) in more_rows {
                    list = list.child(self.render_lexicon_dl_row(p, icon_path, label, body));
                }
                section = section.child(list.with_animation(
                    ("lx-more-open", card_key),
                    Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                    |el, v| el.opacity(v).mt(px((1.0 - v) * 4.0)),
                ));
            }

            extras_col = extras_col.child(section);
        }

        div()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(head_el)
            .when(has_extras, |card| {
                if let Some(ep) = reveal_epoch {
                    card.child(extras_col.with_animation(
                        ("lx-rev-extras", ep * 10 + term_idx as u64),
                        Animation::new(Duration::from_millis(300)),
                        |el, t| {
                            let e = stagger_ease_out(t, 0.18, 0.82);
                            el.opacity(e).mt(px((1.0 - e) * 5.0))
                        },
                    ))
                } else {
                    card.child(extras_col)
                }
            })
            .into_any_element()
    }

    fn render_lexicon_ai_prompt_box(
        &self,
        id_key: impl Into<gpui::ElementId>,
        prompt: &str,
        p: LexPalette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let trimmed = prompt.trim();
        if trimmed.is_empty() {
            return None;
        }
        let txt = trimmed.to_string();
        Some(
            div()
                .px(px(14.0))
                .py(px(12.0))
                .rounded(px(10.0))
                .bg(p.well)
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    svg()
                                        .path("icons/pen.svg")
                                        .size(px(13.0))
                                        .flex_shrink_0()
                                        .text_color(p.sub),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(gpui::FontWeight::MEDIUM)
                                        .text_color(p.sub)
                                        .child("参考描述"),
                                ),
                        )
                        .child(
                            div()
                                .id(id_key)
                                .h(px(24.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .hover(|s| s.bg(p.hover).text_color(p.ink))
                                .flex()
                                .items_center()
                                .gap(px(4.5))
                                .text_size(px(11.5))
                                .text_color(p.sub)
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.runtime.clipboard.mark_self_copied(&txt);
                                    let _ = this.runtime.platform.copy_text(&txt);
                                    this.toast_success("已复制");
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/copy.svg")
                                        .size(px(12.5))
                                        .text_color(p.sub),
                                )
                                .child("复制"),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w(px(0.0))
                        .whitespace_normal()
                        .text_size(px(13.0))
                        .line_height(px(21.0))
                        .text_color(p.ink)
                        .child(trimmed.to_string()),
                )
                .into_any_element(),
        )
    }

    fn render_lexicon_dl_row(
        &self,
        p: LexPalette,
        icon_path: &'static str,
        label: String,
        body: String,
    ) -> AnyElement {
        div()
            .flex()
            .items_start()
            .gap(px(10.0))
            .child(
                div()
                    .w(px(16.0))
                    .pt(px(3.5))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(icon_path)
                            .size(px(13.5))
                            .text_color(p.sub),
                    ),
            )
            .when(!label.is_empty(), |row| {
                row.child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .line_height(px(20.5))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.sub)
                        .whitespace_nowrap()
                        .child(label),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .whitespace_normal()
                    .text_size(px(12.5))
                    .line_height(px(20.5))
                    .text_color(p.ink)
                    .child(body),
            )
            .into_any_element()
    }

    fn render_lexicon_anchor(
        &self,
        p: LexPalette,
        anchor: &LexiconAnchor,
        tune_opt: Option<f32>,
        slider_target: Option<SliderTarget>,
        salt: usize,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        match anchor {
            LexiconAnchor::Sequence { steps } => {
                let valid_steps: Vec<&String> = steps
                    .iter()
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                if valid_steps.is_empty() {
                    return None;
                }
                let mut row = div()
                    .min_h(px(46.0))
                    .px(px(14.0))
                    .py(px(8.0))
                    .rounded(px(7.0))
                    .bg(p.well)
                    .flex()
                    .items_center()
                    .justify_around()
                    .gap(px(8.0));

                for (i, step) in valid_steps.iter().enumerate() {
                    if i > 0 {
                        row = row.child(
                            svg()
                                .path("icons/chevron-right.svg")
                                .size(px(13.0))
                                .flex_shrink_0()
                                .text_color(p.sub),
                        );
                    }
                    row = row.child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(p.ink)
                            .child((*step).clone()),
                    );
                }
                Some(row.into_any_element())
            }
            LexiconAnchor::Ledger {
                example,
                unit,
                total,
                parts,
            } => {
                if parts.is_empty() {
                    return None;
                }
                let first_ratio = parts
                    .first()
                    .map(|pt| {
                        if *total > 0.0 {
                            (pt.value / *total).clamp(0.04, 0.96) as f32
                        } else {
                            0.5
                        }
                    })
                    .unwrap_or(0.5);

                Some(
                    div()
                        .min_h(px(48.0))
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(7.0))
                        .bg(p.well)
                        .flex()
                        .items_center()
                        .gap(px(14.0))
                        .child(
                            div()
                                .pr(px(14.0))
                                .border_r_1()
                                .border_color(p.edge)
                                .flex()
                                .items_baseline()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.sub)
                                        .child(if *example { "示例 · 合计" } else { "合计" }),
                                )
                                .child(
                                    div()
                                        .text_size(px(15.0))
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(p.ink)
                                        .child(format!("{} {}", format_number(*total), unit)),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(5.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(8.0))
                                        .children(parts.iter().map(|pt| {
                                            div()
                                                .flex()
                                                .items_baseline()
                                                .gap(px(4.0))
                                                .text_size(px(12.0))
                                                .child(
                                                    div().text_color(p.sub).child(pt.label.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                                        .text_color(p.metal)
                                                        .child(format!(
                                                            "{} {}",
                                                            format_number(pt.value),
                                                            unit
                                                        )),
                                                )
                                        })),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .h(px(6.0))
                                        .rounded(px(2.0))
                                        .overflow_hidden()
                                        .flex()
                                        .gap(px(3.0))
                                        .child(
                                            div()
                                                .h_full()
                                                .w(gpui::relative(first_ratio))
                                                .bg(p.metal),
                                        )
                                        .child(div().flex_1().h_full().bg(p.sub).opacity(0.45)),
                                ),
                        )
                        .into_any_element(),
                )
            }
            LexiconAnchor::Visual { effect } => Some(self.render_lexicon_visual_demo(
                p,
                *effect,
                tune_opt,
                slider_target,
                salt,
                cx,
            )),
        }
    }

    fn render_lexicon_visual_demo(
        &self,
        p: LexPalette,
        effect: VisualEffect,
        tune_opt: Option<f32>,
        slider_target: Option<SliderTarget>,
        salt: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (label, min, max, step, default_val, unit) = effect.control_spec();
        let val = effect.clamp_tune(tune_opt.unwrap_or(default_val));
        let ratio = ((val - min) / (max - min).max(1.0)).clamp(0.0, 1.0);
        let dark_ink = rgba(0x121210ff);

        let star_widget = |size_px: f32, eye_scale: f32, seal_px: f32| {
            let eye_w = (size_px * 0.14 * eye_scale).max(1.6);
            let eye_h = (size_px * 0.21 * eye_scale).max(2.2);
            let pupil_w = (eye_w * 0.52).max(1.0);
            let pupil_h = (eye_h * 0.56).max(1.2);
            let eye_gap = (size_px * 0.04).max(1.0);

            let mut container = div()
                .relative()
                .w(px(size_px + seal_px * 2.0))
                .h(px(size_px + seal_px * 2.0))
                .flex()
                .items_center()
                .justify_center();

            if seal_px > 0.2 {
                // 8 方向白色轮廓层模拟真实模切白边
                let offsets: &[(f32, f32)] = &[
                    (1.0, 0.0),
                    (-1.0, 0.0),
                    (0.0, 1.0),
                    (0.0, -1.0),
                    (0.707, 0.707),
                    (-0.707, 0.707),
                    (0.707, -0.707),
                    (-0.707, -0.707),
                ];
                for &(ox, oy) in offsets {
                    container = container.child(
                        svg()
                            .path("icons/lex-star.svg")
                            .size(px(size_px))
                            .text_color(rgba(0xffffffff))
                            .absolute()
                            .left(px(seal_px + ox * seal_px))
                            .top(px(seal_px + oy * seal_px)),
                    );
                }
            }

            container
                .child(
                    svg()
                        .path("icons/lex-star.svg")
                        .size(px(size_px))
                        .text_color(dark_ink),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(eye_gap))
                        .child(
                            div()
                                .w(px(eye_w))
                                .h(px(eye_h))
                                .rounded_full()
                                .bg(rgba(0xffffffff))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .w(px(pupil_w))
                                        .h(px(pupil_h))
                                        .rounded_full()
                                        .bg(dark_ink),
                                ),
                        )
                        .child(
                            div()
                                .w(px(eye_w))
                                .h(px(eye_h))
                                .rounded_full()
                                .bg(rgba(0xffffffff))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .w(px(pupil_w))
                                        .h(px(pupil_h))
                                        .rounded_full()
                                        .bg(dark_ink),
                                ),
                        ),
                )
        };

        let grid_backdrop = || {
            canvas(
                |_, _, _| {},
                |bounds, _, window, _| {
                    let line_color = rgba(0xffffff38);
                    let step = 16.0_f32;
                    let mut x = f32::from(bounds.origin.x);
                    let right = f32::from(bounds.origin.x + bounds.size.width);
                    while x < right {
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(px(x), bounds.origin.y),
                                gpui::size(px(1.0), bounds.size.height),
                            ),
                            line_color,
                        ));
                        x += step;
                    }
                    let mut y = f32::from(bounds.origin.y);
                    let bottom = f32::from(bounds.origin.y + bounds.size.height);
                    while y < bottom {
                        window.paint_quad(gpui::fill(
                            Bounds::new(
                                point(bounds.origin.x, px(y)),
                                gpui::size(bounds.size.width, px(1.0)),
                            ),
                            line_color,
                        ));
                        y += step;
                    }
                },
            )
            .absolute()
            .inset_0()
        };

        let plate = match effect {
            VisualEffect::Offset => div()
                .h(px(74.0))
                .w(gpui::relative(0.54))
                .bg(rgba(0xd9f679ff))
                .flex()
                .items_center()
                .justify_around()
                .px(px(14.0))
                .child(
                    svg()
                        .path("icons/lex-wordmark.svg")
                        .w(px(108.0))
                        .h(px(45.0))
                        .text_color(dark_ink),
                )
                .child(
                    svg()
                        .path("icons/chevron-right.svg")
                        .size(px(15.0))
                        .text_color(dark_ink),
                )
                .child(
                    div()
                        .relative()
                        .w(px(120.0))
                        .h(px(62.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path("icons/lex-wordmark.svg")
                                .w(px(108.0))
                                .h(px(45.0))
                                .text_color(rgba(0xff501eff))
                                .absolute()
                                .left(px(2.0 + val))
                                .top(px(2.0 + val)),
                        )
                        .child(
                            svg()
                                .path("icons/lex-wordmark.svg")
                                .w(px(108.0))
                                .h(px(45.0))
                                .text_color(dark_ink)
                                .absolute()
                                .left(px(2.0))
                                .top(px(2.0)),
                        ),
                ),
            VisualEffect::Shadow => {
                let spread = val * 0.45;
                div()
                    .h(px(74.0))
                    .w(gpui::relative(0.54))
                    .bg(rgba(0xd9f679ff))
                    .flex()
                    .items_center()
                    .justify_around()
                    .px(px(14.0))
                    .child(
                        svg()
                            .path("icons/lex-wordmark.svg")
                            .w(px(108.0))
                            .h(px(45.0))
                            .text_color(dark_ink),
                    )
                    .child(
                        svg()
                            .path("icons/chevron-right.svg")
                            .size(px(15.0))
                            .text_color(dark_ink),
                    )
                    .child(
                        div()
                            .relative()
                            .w(px(120.0))
                            .h(px(62.0))
                            .child(
                                svg()
                                    .path("icons/lex-wordmark.svg")
                                    .w(px(108.0))
                                    .h(px(45.0))
                                    .text_color(rgba(0x151d0a44))
                                    .absolute()
                                    .left(px(5.0 - spread))
                                    .top(px(7.0 + spread)),
                            )
                            .child(
                                svg()
                                    .path("icons/lex-wordmark.svg")
                                    .w(px(108.0))
                                    .h(px(45.0))
                                    .text_color(rgba(0x151d0a55))
                                    .absolute()
                                    .left(px(5.0 + spread))
                                    .top(px(7.0 + spread)),
                            )
                            .child(
                                svg()
                                    .path("icons/lex-wordmark.svg")
                                    .w(px(108.0))
                                    .h(px(45.0))
                                    .text_color(rgba(0x151d0a77))
                                    .absolute()
                                    .left(px(5.0))
                                    .top(px(7.0)),
                            )
                            .child(
                                svg()
                                    .path("icons/lex-wordmark.svg")
                                    .w(px(108.0))
                                    .h(px(45.0))
                                    .text_color(dark_ink)
                                    .absolute()
                                    .left(px(2.0))
                                    .top(px(2.0)),
                            ),
                    )
            }
            VisualEffect::Optical => {
                let scale = val / 100.0;
                div()
                    .relative()
                    .h(px(74.0))
                    .w(gpui::relative(0.54))
                    .bg(rgba(0xf49fd4ff))
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_around()
                    .px(px(18.0))
                    .child(grid_backdrop())
                    .child(star_widget(48.0, scale, 0.0))
                    .child(star_widget(24.0, scale, 0.0))
                    .child(star_widget(16.0, scale, 0.0))
            }
            VisualEffect::Seal => div()
                .relative()
                .h(px(74.0))
                .w(gpui::relative(0.54))
                .bg(rgba(0x93baf5ff))
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(grid_backdrop())
                .child(star_widget(48.0, 1.0, val)),
        };

        let target_minus = slider_target.clone();
        let target_plus = slider_target.clone();
        let target_drag = slider_target.clone();

        let track_bounds_cell = std::rc::Rc::new(std::cell::Cell::new(Bounds::<Pixels>::default()));
        let tb_capture = track_bounds_cell.clone();
        let tb_click = track_bounds_cell.clone();

        div()
            .rounded(px(7.0))
            .bg(p.well)
            .overflow_hidden()
            .flex()
            .items_center()
            .child(plate)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .px(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(px(12.5)).text_color(p.ink).child(label))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(p.sub)
                                    .child(format!("{} {}", format_number(val as f64), unit)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(("lx-sl-minus", salt))
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .bg(p.hover)
                                    .hover(|s| s.bg(p.sel))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .text_color(p.ink)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(t) = &target_minus {
                                            this.lexicon_apply_slider_value(t, val - step, cx);
                                        }
                                    }))
                                    .child("−"),
                            )
                            .child(
                                div()
                                    .id(("lx-sl-track", salt))
                                    .relative()
                                    .flex_1()
                                    .h(px(20.0))
                                    .flex()
                                    .items_center()
                                    .cursor_ew_resize()
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                            if let Some(t) = &target_drag {
                                                let b = tb_click.get();
                                                let w = f32::from(b.size.width).max(1.0);
                                                let rel = ((f32::from(ev.position.x)
                                                    - f32::from(b.origin.x))
                                                    / w)
                                                    .clamp(0.0, 1.0);
                                                let next = min + rel * (max - min);
                                                this.lexicon_state.slider_dragging =
                                                    Some((t.clone(), b));
                                                this.lexicon_apply_slider_value(t, next, cx);
                                            }
                                        }),
                                    )
                                    .child(
                                        canvas(
                                            move |bounds, _, _| {
                                                tb_capture.set(bounds);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(px(4.0))
                                            .rounded_full()
                                            .bg(p.edge)
                                            .overflow_hidden()
                                            .child(
                                                div()
                                                    .h_full()
                                                    .w(gpui::relative(ratio))
                                                    .bg(p.metal),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .absolute()
                                            .left(gpui::relative(ratio))
                                            .ml(px(-6.0))
                                            .w(px(12.0))
                                            .h(px(12.0))
                                            .rounded_full()
                                            .bg(p.metal)
                                            .border_1()
                                            .border_color(p.foot),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("lx-sl-plus", salt))
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .bg(p.hover)
                                    .hover(|s| s.bg(p.sel))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(px(12.0))
                                    .text_color(p.ink)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(t) = &target_plus {
                                            this.lexicon_apply_slider_value(t, val + step, cx);
                                        }
                                    }))
                                    .child("+"),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_lexicon_archive(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let shelf = self.lexicon_is_shelf();
        let all = self.lexicon_filtered_archive_all();
        let items = self.lexicon_filtered_archive_items();

        let one = self.lexicon_state.filter_path.first().cloned();
        let two = self.lexicon_state.filter_path.get(1).cloned();
        let three = self.lexicon_state.filter_path.get(2).cloned();

        let scope_title = one.clone().unwrap_or_else(|| {
            if self.lexicon_state.filter_index {
                "总索引".into()
            } else {
                "全部术语".into()
            }
        });

        let count_for = |d: Option<&str>, c: Option<&str>| -> usize {
            all.iter()
                .filter(|item| {
                    d.is_none_or(|dv| item.path[0] == dv) && c.is_none_or(|cv| item.path[1] == cv)
                })
                .count()
        };

        let facet_trigger = |id: &'static str,
                             kind: FacetDropdown,
                             label: String,
                             active: bool| {
            div()
                .id(id)
                .h(px(28.0))
                .max_w(px(116.0))
                .px(px(8.0))
                .rounded(px(6.0))
                .bg(if active { p.soft } else { p.well })
                .border_1()
                .border_color(if active { p.accent } else { p.line })
                .flex()
                .items_center()
                .gap(px(5.0))
                .text_size(px(12.0))
                .text_color(if active { p.accent } else { p.ink })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.lexicon_state.filter_dropdown =
                        if this.lexicon_state.filter_dropdown == Some(kind) {
                            None
                        } else {
                            Some(kind)
                        };
                    cx.notify();
                }))
                .child(
                    div()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(label),
                )
                .child(
                    svg()
                        .path("icons/chevron-down.svg")
                        .size(px(11.0))
                        .flex_shrink_0()
                        .text_color(if active { p.accent } else { p.sub }),
                )
        };

        let filter_bar = div()
            .px(px(22.0))
            .py(px(11.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(9.0))
            .child(
                div()
                    .text_size(px(16.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.ink)
                    .child(scope_title),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(p.sub)
                    .child(format!("{} 个术语", items.len())),
            )
            .child(div().flex_1())
            .child(facet_trigger(
                "lx-facet-tags",
                FacetDropdown::Tags,
                self.lexicon_state
                    .filter_tag
                    .clone()
                    .unwrap_or_else(|| "全部标签".into()),
                self.lexicon_state.filter_tag.is_some(),
            ))
            .child(facet_trigger(
                "lx-facet-projects",
                FacetDropdown::Projects,
                self.lexicon_state
                    .filter_project
                    .clone()
                    .unwrap_or_else(|| "全部项目".into()),
                self.lexicon_state.filter_project.is_some(),
            ));

        if shelf {
            let mut covers: Vec<(&str, usize, bool)> = domain_names()
                .into_iter()
                .map(|d| (d, count_for(Some(d), None), false))
                .collect();
            covers.push(("总索引", all.len(), true));

            let row1 = &covers[..4];
            let row2 = &covers[4..];

            let render_cover = |(idx, (name, cnt, is_index)): (usize, &(&'static str, usize, bool))| {
                let (paper, print, glyph) = domain_cover_style(name);
                let dom_name = (*name).to_string();
                let is_idx = *is_index;
                let sub_label = if is_idx {
                    format!("全部 {} 个术语", cnt)
                } else {
                    format!("{} 个术语", cnt)
                };
                div()
                    .id(("lx-cover", idx))
                    .w(px(128.0))
                    .h(px(154.0))
                    .rounded_tl(px(4.0))
                    .rounded_bl(px(4.0))
                    .rounded_tr(px(8.0))
                    .rounded_br(px(8.0))
                    .bg(paper)
                    .border_1()
                    .border_color(rgba(0x00000018))
                    .relative()
                    .overflow_hidden()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if is_idx {
                            this.lexicon_state.filter_index = true;
                            this.lexicon_browse(Vec::new(), false, window, cx);
                        } else {
                            this.lexicon_browse(vec![dom_name.clone()], true, window, cx);
                        }
                    }))
                    // 左侧书脊阴影条
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .bottom(px(0.0))
                            .w(px(10.0))
                            .bg(rgba(0x0000001a))
                            .border_r_1()
                            .border_color(rgba(0xffffff2e)),
                    )
                    // 底部书页边缘线
                    .child(
                        div()
                            .absolute()
                            .left(px(4.0))
                            .right(px(2.0))
                            .bottom(px(2.0))
                            .h(px(4.0))
                            .rounded(px(2.0))
                            .bg(rgba(0xfffef5cc)),
                    )
                    .child(
                        div()
                            .pl(px(18.0))
                            .pt(px(12.0))
                            .pr(px(10.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(print)
                                    .child(*name),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(print)
                                    .opacity(0.8)
                                    .child(sub_label),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .right(px(12.0))
                            .bottom(px(14.0))
                            .opacity(0.24)
                            .child(svg().path(glyph).size(px(46.0)).text_color(print)),
                    )
            };

            return div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(filter_bar)
                .child(
                    div()
                        .id("lx-shelf-scroll")
                        .flex_1()
                        .min_h(px(0.0))
                        .overflow_y_scroll()
                        .px(px(24.0))
                        .pt(px(6.0))
                        .pb(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(18.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .children(row1.iter().enumerate().map(render_cover)),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .children(
                                    row2.iter()
                                        .enumerate()
                                        .map(|(i, c)| render_cover((i + 4, c))),
                                ),
                        ),
                )
                .into_any_element();
        }

        // 二级目录侧栏（仅当已选定一级领域时出现）
        let left_tree = one.as_ref().map(|dom| {
            let mut cats = vec!["全部".to_string()];
            cats.extend(category_names(dom).into_iter().map(str::to_string));
            let active_two = two.clone().unwrap_or_else(|| "全部".into());
            let dom_clone = dom.clone();

            div()
                .id("lx-tree")
                .w(px(147.0))
                .flex_shrink_0()
                .h_full()
                .px(px(9.0))
                .py(px(10.0))
                .bg(p.well)
                .border_r_1()
                .border_color(p.line)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .children(cats.into_iter().enumerate().map(|(idx, cat)| {
                    let is_act = active_two == cat;
                    let cnt = if cat == "全部" {
                        count_for(Some(&dom_clone), None)
                    } else {
                        count_for(Some(&dom_clone), Some(&cat))
                    };
                    let d_click = dom_clone.clone();
                    let c_click = cat.clone();
                    div()
                        .id(("lx-two", idx))
                        .h(px(33.0))
                        .px(px(10.0))
                        .rounded(px(5.0))
                        .bg(if is_act { p.soft } else { rgba(0x00000000) })
                        .hover(|s| s.bg(if is_act { p.soft } else { p.hover }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(12.5))
                        .text_color(if is_act { p.accent } else { p.ink })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let next_path = if c_click == "全部" {
                                vec![d_click.clone()]
                            } else {
                                vec![d_click.clone(), c_click.clone()]
                            };
                            this.lexicon_browse(next_path, false, window, cx);
                        }))
                        .child(cat)
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(if is_act { p.accent } else { p.sub })
                                .child(cnt.to_string()),
                        )
                }))
        });

        // 三级细分按需筛选栏（仅当已选定二级分类时才显示！）
        let branch_tabs = if let (Some(dom), Some(cat)) = (&one, &two) {
            let mut subs = vec!["全部".to_string()];
            subs.extend(subcategory_names(dom, cat).into_iter().map(str::to_string));
            let active_three = three.clone().unwrap_or_else(|| "全部".into());
            let d_base = dom.clone();
            let c_base = cat.clone();

            Some(
                div()
                    .min_h(px(42.0))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(p.line)
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(5.0))
                    .py(px(6.0))
                    .children(subs.into_iter().enumerate().map(|(idx, sub)| {
                        let is_act = active_three == sub;
                        let d_click = d_base.clone();
                        let c_click = c_base.clone();
                        let s_click = sub.clone();
                        div()
                            .id(("lx-three", idx))
                            .h(px(25.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(if is_act { p.soft } else { rgba(0x00000000) })
                            .hover(|s| s.bg(if is_act { p.soft } else { p.hover }))
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .text_color(if is_act { p.accent } else { p.sub })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let next_path = if s_click == "全部" {
                                    vec![d_click.clone(), c_click.clone()]
                                } else {
                                    vec![d_click.clone(), c_click.clone(), s_click.clone()]
                                };
                                this.lexicon_browse(next_path, false, window, cx);
                            }))
                            .child(sub)
                    })),
            )
        } else {
            None
        };

        let has_any_filter = !self.query.trim().is_empty()
            || self.lexicon_state.filter_tag.is_some()
            || self.lexicon_state.filter_project.is_some();

        let records_body: AnyElement = if items.is_empty() {
            div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(p.ink)
                        .child(if has_any_filter {
                            "没有匹配的术语"
                        } else {
                            "这里还没有术语"
                        }),
                )
                .child(if has_any_filter {
                    div()
                        .id("lx-empty-reset")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(p.sel)
                        .hover(|s| s.bg(p.hover))
                        .text_size(px(12.5))
                        .text_color(p.ink)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            let cur_path = this.lexicon_state.filter_path.clone();
                            this.lexicon_browse(cur_path, true, window, cx);
                        }))
                        .child("清除筛选")
                } else {
                    div()
                        .id("lx-empty-ask")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(6.0))
                        .bg(p.sel)
                        .hover(|s| s.bg(p.hover))
                        .text_size(px(12.5))
                        .text_color(p.ink)
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.lexicon_start_fresh(window, cx);
                        }))
                        .child("去提问")
                })
                .into_any_element()
        } else {
            div()
                .id("lx-saved-list")
                .flex_1()
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.lexicon_state.archive_scroll_handle)
                .flex()
                .flex_col()
                .children(items.into_iter().enumerate().map(|(idx, entry)| {
                    let (stamp_bg, stamp_icon) = domain_stamp_style(&entry.path[0]);
                    let term_click = entry.term_zh.clone();
                    let proj_label = if entry.projects.is_empty() {
                        String::new()
                    } else if entry.projects.len() == 1 {
                        entry.projects[0].clone()
                    } else {
                        format!("{} +{}", entry.projects[0], entry.projects.len() - 1)
                    };

                    div()
                        .id(("lx-rec", idx))
                        .h(px(58.0))
                        .flex_shrink_0()
                        .px(px(6.0))
                        .when(idx > 0, |el| el.border_t_1().border_color(p.line))
                        .hover(|s| s.bg(p.hover))
                        .flex()
                        .items_center()
                        .gap(px(12.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.lexicon_open_detail(term_click.clone(), window, cx);
                        }))
                        .child(
                            div()
                                .w(px(36.0))
                                .h(px(36.0))
                                .rounded(px(7.0))
                                .bg(stamp_bg)
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(stamp_icon)
                                        .size(px(19.0))
                                        .text_color(rgba(0x181924ff)),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(6.0))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .text_size(px(13.5))
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(p.ink)
                                                .whitespace_nowrap()
                                                .child(entry.term_zh.clone()),
                                        )
                                        .when(!entry.term_en.trim().is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .text_color(p.sub)
                                                    .overflow_hidden()
                                                    .whitespace_nowrap()
                                                    .child(entry.term_en.clone()),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(p.sub)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(
                                            entry
                                                .path
                                                .iter()
                                                .map(|s| s.trim())
                                                .filter(|s| !s.is_empty())
                                                .collect::<Vec<_>>()
                                                .join(" / "),
                                        ),
                                ),
                        )
                        .when(!proj_label.is_empty(), |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(px(108.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(11.5))
                                    .text_color(p.sub)
                                    .child(proj_label),
                            )
                        })
                }))
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(filter_bar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .border_t_1()
                    .border_color(p.line)
                    .flex()
                    .when_some(left_tree, |row, tree| row.child(tree))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .px(px(16.0))
                            .flex()
                            .flex_col()
                            .when_some(branch_tabs, |col, tabs| col.child(tabs))
                            .child(records_body),
                    ),
            )
            .into_any_element()
    }

    fn render_lexicon_facet_menu(
        &self,
        p: LexPalette,
        kind: FacetDropdown,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (all_label, values, current) = match kind {
            FacetDropdown::Tags => (
                "全部标签",
                self.runtime.lexicon.distinct_tags(),
                self.lexicon_state.filter_tag.clone(),
            ),
            FacetDropdown::Projects => (
                "全部项目",
                self.runtime.lexicon.distinct_projects(),
                self.lexicon_state.filter_project.clone(),
            ),
        };

        let right_px = match kind {
            FacetDropdown::Tags => px(124.0),
            FacetDropdown::Projects => px(22.0),
        };

        div()
            .id("lx-facet-menu")
            .absolute()
            .top(px(90.0))
            .right(right_px)
            .w(px(154.0))
            .max_h(px(220.0))
            .overflow_y_scroll()
            .p(px(4.0))
            .rounded(px(8.0))
            .bg(p.picker_bg)
            .border_1()
            .border_color(p.edge)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .id("lx-facet-all")
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if current.is_none() {
                        p.sel
                    } else {
                        rgba(0x00000000)
                    })
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(if current.is_none() { p.ink } else { p.sub })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match kind {
                            FacetDropdown::Tags => this.lexicon_state.filter_tag = None,
                            FacetDropdown::Projects => this.lexicon_state.filter_project = None,
                        }
                        this.lexicon_state.filter_dropdown = None;
                        this.lexicon_state.saved_archive_scroll_y = px(0.0);
                        cx.notify();
                    }))
                    .child(all_label),
            )
            .children(values.into_iter().enumerate().map(|(idx, val)| {
                let is_sel = current.as_deref() == Some(val.as_str());
                let v_click = val.clone();
                div()
                    .id(("lx-facet-opt", idx))
                    .h(px(28.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .bg(if is_sel { p.soft } else { rgba(0x00000000) })
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .text_size(px(12.0))
                    .text_color(if is_sel { p.accent } else { p.ink })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match kind {
                            FacetDropdown::Tags => {
                                this.lexicon_state.filter_tag = Some(v_click.clone())
                            }
                            FacetDropdown::Projects => {
                                this.lexicon_state.filter_project = Some(v_click.clone())
                            }
                        }
                        this.lexicon_state.filter_dropdown = None;
                        this.lexicon_state.saved_archive_scroll_y = px(0.0);
                        cx.notify();
                    }))
                    .child(val)
            }))
            .into_any_element()
    }

    fn render_lexicon_detail(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let Some(term_name) = self.lexicon_state.current_detail_term.as_deref() else {
            return self.render_lexicon_archive(p, cx);
        };
        let Some(entry) = self.runtime.lexicon.get_archived_by_name(term_name) else {
            return self.render_lexicon_archive(p, cx);
        };

        let (stamp_bg, stamp_icon) = domain_stamp_style(&entry.path[0]);
        let paste_txt = entry.paste_text();
        let reuse_ref = LexiconRef::from_archived(&entry);
        let term_for_edit = entry.term_zh.clone();
        let term_for_rm = entry.term_zh.clone();
        let ans = &entry.latest_answer;
        let slider_target = match &ans.anchor {
            LexiconAnchor::Visual { effect } => Some(SliderTarget::DetailTerm {
                term_zh: entry.term_zh.clone(),
                effect: *effect,
            }),
            _ => None,
        };

        let mut crumb = div()
            .mb(px(10.0))
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(2.0))
            .text_size(px(12.0))
            .text_color(p.sub)
            .child(
                div()
                    .id("lx-crumb-root")
                    .h(px(24.0))
                    .px(px(6.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.lexicon_browse(Vec::new(), true, window, cx);
                    }))
                    .child(svg().path("icons/book.svg").size(px(12.0)).text_color(p.sub))
                    .child("词库"),
            );

        for (i, seg) in entry.path.iter().enumerate() {
            let target_path = entry.path[..=i].to_vec();
            crumb = crumb
                .child(
                    svg()
                        .path("icons/chevron-right.svg")
                        .size(px(11.0))
                        .text_color(p.sub),
                )
                .child(
                    div()
                        .id(("lx-crumb", i))
                        .h(px(24.0))
                        .px(px(6.0))
                        .rounded(px(5.0))
                        .hover(|s| s.bg(p.hover))
                        .flex()
                        .items_center()
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.lexicon_browse(target_path.clone(), true, window, cx);
                        }))
                        .child(seg.clone()),
                );
        }

        crumb = crumb
            .child(div().flex_1())
            .child(
                div()
                    .id("lx-detail-edit")
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_color(p.ink)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.lexicon_open_archive_modal(
                            term_for_edit.clone(),
                            None,
                            None,
                            None,
                            window,
                            cx,
                        );
                    }))
                    .child(svg().path("icons/pen.svg").size(px(12.0)).text_color(p.sub))
                    .child("编辑"),
            )
            .child(
                div()
                    .id("lx-detail-rm")
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(p.hover))
                    .flex()
                    .items_center()
                    .text_color(p.danger)
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.lexicon_state.modal = Some(LexiconModal::RemoveConfirm {
                            term_zh: term_for_rm.clone(),
                        });
                        this.lexicon_focus_target(LexiconInputTarget::None, window);
                        cx.notify();
                    }))
                    .child("移除"),
            );

        div()
            .id("lx-detail-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(22.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .child(crumb)
            // 标题 + 回贴 + 引用提问
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(7.0))
                            .bg(stamp_bg)
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(stamp_icon)
                                    .size(px(18.0))
                                    .text_color(rgba(0x181924ff)),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .items_baseline()
                            .flex_wrap()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .when(!entry.term_en.trim().is_empty(), |el| el.mr(px(10.0)))
                                    .text_size(px(21.5))
                                    .line_height(px(29.0))
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(p.ink)
                                    .child(entry.term_zh.clone()),
                            )
                            .when(!entry.term_en.trim().is_empty(), |row| {
                                row.child(
                                    div()
                                        .min_w(px(0.0))
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(p.sub)
                                        .child(entry.term_en.trim().to_string()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .id("lx-detail-paste")
                            .h(px(28.0))
                            .px(px(9.0))
                            .rounded(px(5.0))
                            .bg(p.sel)
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .text_color(p.ink)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.perform_auto_paste(paste_txt.clone(), cx);
                            }))
                            .child(svg().path("icons/copy.svg").size(px(12.5)).text_color(p.ink))
                            .child("回贴"),
                    )
                    .child(
                        div()
                            .id("lx-detail-reuse")
                            .h(px(28.0))
                            .px(px(10.0))
                            .rounded(px(5.0))
                            .bg(p.metal)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.foot)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.lexicon_start_fresh(window, cx);
                                this.lexicon_attach_ref(reuse_ref.clone(), window, cx);
                            }))
                            .child(svg().path("icons/chat.svg").size(px(12.5)).text_color(p.foot))
                            .child("引用提问"),
                    ),
            )
            // 一句话定义
            .child(
                div()
                    .my(px(10.0))
                    .text_size(px(13.5))
                    .line_height(px(23.5))
                    .text_color(p.ink)
                    .child(ans.one_liner.clone()),
            )
            .when_some(
                self.render_lexicon_anchor(p, &ans.anchor, entry.tune, slider_target, 999, cx),
                |el, anchor_el| el.child(anchor_el),
            )
            .when_some(
                self.render_lexicon_ai_prompt_box(
                    "lx-detail-ai-prompt-copy",
                    &ans.ai_prompt,
                    p,
                    cx,
                ),
                |el, prompt_el| el.child(div().mt(px(8.0)).child(prompt_el)),
            )
            // 标签 / 项目 / 备注元数据区
            .child(
                div()
                    .mt(px(8.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().w(px(40.0)).text_size(px(12.0)).text_color(p.sub).child("标签"))
                            .child(if entry.tags.is_empty() {
                                div().text_size(px(12.0)).text_color(p.sub).child("—").into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .children(entry.tags.iter().enumerate().map(|(ti, tag)| {
                                        let t_click = tag.clone();
                                        div()
                                            .id(("lx-d-tag", ti))
                                            .h(px(24.0))
                                            .px(px(7.0))
                                            .rounded(px(5.0))
                                            .bg(p.hover)
                                            .hover(|s| s.bg(p.sel))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(12.0))
                                            .text_color(p.sub)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.lexicon_state.filter_path.clear();
                                                this.lexicon_state.filter_index = false;
                                                this.lexicon_state.filter_project = None;
                                                this.lexicon_state.filter_tag = Some(t_click.clone());
                                                this.lexicon_browse(Vec::new(), false, window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/tag.svg")
                                                    .size(px(11.5))
                                                    .text_color(p.sub),
                                            )
                                            .child(tag.clone())
                                    }))
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().w(px(40.0)).text_size(px(12.0)).text_color(p.sub).child("项目"))
                            .child(if entry.projects.is_empty() {
                                div().text_size(px(12.0)).text_color(p.sub).child("—").into_any_element()
                            } else {
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .gap(px(5.0))
                                    .children(entry.projects.iter().enumerate().map(|(pi, proj)| {
                                        let p_click = proj.clone();
                                        div()
                                            .id(("lx-d-proj", pi))
                                            .h(px(24.0))
                                            .px(px(7.0))
                                            .rounded(px(5.0))
                                            .bg(p.hover)
                                            .hover(|s| s.bg(p.sel))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .text_size(px(12.0))
                                            .text_color(p.sub)
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.lexicon_state.filter_path.clear();
                                                this.lexicon_state.filter_index = false;
                                                this.lexicon_state.filter_tag = None;
                                                this.lexicon_state.filter_project =
                                                    Some(p_click.clone());
                                                this.lexicon_browse(Vec::new(), false, window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/folder.svg")
                                                    .size(px(11.5))
                                                    .text_color(p.sub),
                                            )
                                            .child(proj.clone())
                                    }))
                                    .into_any_element()
                            }),
                    )
                    .when(!entry.note.trim().is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .items_start()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .w(px(40.0))
                                        .text_size(px(12.0))
                                        .text_color(p.sub)
                                        .child("备注"),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .text_size(px(12.5))
                                        .text_color(p.ink)
                                        .child(entry.note.clone()),
                                ),
                        )
                    }),
            )
            // 关联原问答回看列表
            .child(
                div()
                    .mt(px(12.0))
                    .pt(px(10.0))
                    .border_t_1()
                    .border_color(p.line)
                    .text_size(px(11.0))
                    .text_color(p.sub)
                    .child(format!("关联问答 · {}", entry.linked_turns.len())),
            )
            .child(
                div()
                    .mt(px(4.0))
                    .flex()
                    .flex_col()
                    .children(entry.linked_turns.iter().rev().enumerate().map(|(li, lt)| {
                        let thread_id = lt.thread_id.clone();
                        let turn_id = lt.turn_id.clone();
                        let fallback_turn = lt.turn.clone();
                        let origin_name = entry.term_zh.clone();
                        div()
                            .id(("lx-src-turn", li))
                            .min_h(px(36.0))
                            .px(px(6.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let thread = this
                                    .runtime
                                    .lexicon
                                    .get_thread(&thread_id)
                                    .unwrap_or_else(|| LexiconThread {
                                        id: thread_id.clone(),
                                        turns: vec![fallback_turn.clone()],
                                        updated_at_ms: fallback_turn.created_at_ms,
                                    });
                                this.lexicon_stop_generation(window, cx);
                                this.lexicon_state.active_thread = Some(thread);
                                this.lexicon_state.expanded_past_turns.clear();
                                this.lexicon_state
                                    .expanded_past_turns
                                    .insert(turn_id.clone());
                                this.lexicon_state.fresh_reveal_turn_id = None;
                                this.lexicon_state.just_linked_card = None;
                                this.lexicon_state.origin_term = Some(origin_name.clone());
                                this.lexicon_state.question.clear();
                                this.lexicon_state.refs.clear();
                                this.lexicon_show_page(LexiconPage::Chat, window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/chat.svg")
                                    .size(px(13.5))
                                    .flex_shrink_0()
                                    .text_color(p.sub),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(12.5))
                                    .text_color(p.ink)
                                    .child(lt.turn.q.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(p.sub)
                                    .child(lt.turn.model.clone()),
                            )
                            .child(
                                svg()
                                    .path("icons/chevron-right.svg")
                                    .size(px(12.0))
                                    .flex_shrink_0()
                                    .text_color(p.sub),
                            )
                    })),
            )
            .into_any_element()
    }

    fn render_lexicon_history(&self, p: LexPalette, cx: &mut Context<Self>) -> AnyElement {
        let threads = self.runtime.lexicon.list_threads();

        div()
            .id("lx-hist-scroll")
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .px(px(24.0))
            .py(px(16.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .text_size(px(17.0))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(p.ink)
                    .child("最近对话"),
            )
            .child(if threads.is_empty() {
                div()
                    .py(px(48.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.0))
                    .child(div().text_size(px(14.0)).text_color(p.sub).child("还没有对话记录"))
                    .child(
                        div()
                            .id("lx-hist-start")
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(6.0))
                            .bg(p.sel)
                            .text_size(px(12.5))
                            .text_color(p.ink)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.lexicon_start_fresh(window, cx);
                            }))
                            .child("去提问"),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .children(threads.into_iter().enumerate().map(|(idx, th)| {
                        let first_q = th
                            .turns
                            .first()
                            .map(|t| t.q.clone())
                            .unwrap_or_else(|| "未命名对话".into());
                        let turns_cnt = th.turns.len();
                        let th_click = th.clone();
                        div()
                            .id(("lx-th-row", idx))
                            .min_h(px(40.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .hover(|s| s.bg(p.hover))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.lexicon_stop_generation(window, cx);
                                this.lexicon_state.active_thread = Some(th_click.clone());
                                this.lexicon_state.expanded_past_turns.clear();
                                this.lexicon_state.fresh_reveal_turn_id = None;
                                this.lexicon_state.just_linked_card = None;
                                this.lexicon_state.origin_term = None;
                                this.lexicon_state.question.clear();
                                this.lexicon_state.refs.clear();
                                this.lexicon_show_page(LexiconPage::Chat, window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/chat.svg")
                                    .size(px(14.0))
                                    .flex_shrink_0()
                                    .text_color(p.sub),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_size(px(13.0))
                                    .text_color(p.ink)
                                    .child(first_q),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(11.5))
                                    .text_color(p.sub)
                                    .child(format!("{turns_cnt} 轮")),
                            )
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_lexicon_modal(
        &self,
        p: LexPalette,
        modal: &LexiconModal,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dialog_box: AnyElement = match modal {
            LexiconModal::ArchiveLink {
                term_zh,
                existing_turn_count,
                is_edit_only,
                answer,
                path,
                open_level,
                note,
                ..
            } => {
                let (stamp_bg, stamp_icon) = domain_stamp_style(&path[0]);
                let heading = if *is_edit_only {
                    "编辑归档".to_string()
                } else if *existing_turn_count > 0 {
                    "关联到已有术语".to_string()
                } else {
                    "关联归档".to_string()
                };
                let right_badge = if *existing_turn_count > 0 {
                    format!("已关联 {existing_turn_count} 轮")
                } else if *is_edit_only {
                    "仅更新分类与备注".into()
                } else {
                    "推荐归类".into()
                };

                let preview_answer = answer
                    .clone()
                    .or_else(|| {
                        self.runtime
                            .lexicon
                            .get_archived_by_name(term_zh)
                            .map(|e| e.latest_answer)
                    });
                let preview_en = preview_answer
                    .as_ref()
                    .map(|a| a.term_en.trim().to_string())
                    .unwrap_or_default();
                let preview_summary = preview_answer
                    .as_ref()
                    .map(|a| a.one_liner.trim().to_string())
                    .unwrap_or_default();

                let level_labels = ["领域", "分类"];
                let level_options: Vec<Vec<String>> = vec![
                    domain_names().into_iter().map(str::to_string).collect(),
                    category_names(&path[0])
                        .into_iter()
                        .map(str::to_string)
                        .collect(),
                ];

                let caret_visible = self.caret_visible();
                let note_focused = self.lexicon_state.input_target
                    == LexiconInputTarget::ArchiveModal(ArchiveModalField::Note);
                let (nb, nm, na) = note.split_for_render();
                let note_empty = note.text.is_empty();

                div()
                    .id("lx-modal-archive-card")
                    .w(px(440.0))
                    .max_h(px(430.0))
                    .p(px(18.0))
                    .rounded(px(12.0))
                    .bg(p.foot)
                    .border_1()
                    .border_color(p.edge)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .child(
                                div()
                                    .w(px(26.0))
                                    .h(px(26.0))
                                    .rounded(px(6.0))
                                    .bg(stamp_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(stamp_icon)
                                            .size(px(14.0))
                                            .text_color(rgba(0x181924ff)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.ink)
                                    .child(heading),
                            )
                            .child(div().flex_1())
                            .child(
                                div()
                                    .h(px(20.0))
                                    .px(px(7.0))
                                    .rounded(px(5.0))
                                    .bg(p.well)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .text_color(p.sub)
                                    .child(right_badge),
                            ),
                    )
                    // 术语内容校对预览
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .px(px(12.0))
                            .py(px(10.0))
                            .rounded(px(8.0))
                            .bg(p.well)
                            .border_1()
                            .border_color(p.line)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .text_size(px(14.0))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(p.ink)
                                            .child(term_zh.clone()),
                                    )
                                    .when(!preview_en.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(p.sub)
                                                .child(preview_en),
                                        )
                                    }),
                            )
                            .when(!preview_summary.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(px(12.0))
                                        .line_height(px(18.0))
                                        .text_color(p.sub)
                                        .child(preview_summary),
                                )
                            }),
                    )
                    // 两级目录选择：领域 / 分类
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(p.sub)
                                    .child("分类"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child((0..2).fold(
                                        div().flex_1().min_w(px(0.0)).flex().items_center().gap(px(8.0)),
                                        |row, lvl| {
                                            let is_open = *open_level == Some(lvl);
                                            row.when(lvl == 1, |r| {
                                                r.child(
                                                    div()
                                                        .text_size(px(13.0))
                                                        .text_color(p.sub)
                                                        .child("/"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .id(("lx-lvl-btn", lvl))
                                                    .flex_1()
                                                    .min_w(px(0.0))
                                                    .h(px(32.0))
                                                    .px(px(10.0))
                                                    .rounded(px(7.0))
                                                    .bg(if is_open { p.soft } else { p.well })
                                                    .border_1()
                                                    .border_color(if is_open {
                                                        p.accent
                                                    } else {
                                                        p.line
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(6.0))
                                                    .cursor_pointer()
                                                    .hover(|s| s.bg(p.hover))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        if let Some(LexiconModal::ArchiveLink {
                                                            open_level,
                                                            ..
                                                        }) = this.lexicon_state.modal.as_mut()
                                                        {
                                                            *open_level = if *open_level == Some(lvl)
                                                            {
                                                                None
                                                            } else {
                                                                Some(lvl)
                                                            };
                                                        }
                                                        cx.notify();
                                                    }))
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(6.0))
                                                            .min_w(px(0.0))
                                                            .child(
                                                                div()
                                                                    .text_size(px(11.0))
                                                                    .text_color(p.sub)
                                                                    .child(level_labels[lvl]),
                                                            )
                                                            .child(
                                                                div()
                                                                    .text_size(px(12.5))
                                                                    .font_weight(
                                                                        gpui::FontWeight::MEDIUM,
                                                                    )
                                                                    .text_color(if is_open {
                                                                        p.accent
                                                                    } else {
                                                                        p.ink
                                                                    })
                                                                    .whitespace_nowrap()
                                                                    .child(path[lvl].clone()),
                                                            ),
                                                    )
                                                    .child(
                                                        svg()
                                                            .path("icons/chevron-down.svg")
                                                            .flex_shrink_0()
                                                            .size(px(12.0))
                                                            .text_color(p.sub),
                                                    ),
                                            )
                                        },
                                    )),
                            )
                            .when_some(*open_level, |col, lvl| {
                                let opts = &level_options[lvl];
                                let current_val = path[lvl].clone();
                                col.child(
                                    div()
                                        .p(px(6.0))
                                        .rounded(px(8.0))
                                        .bg(p.well)
                                        .border_1()
                                        .border_color(p.line)
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(5.0))
                                        .children(opts.iter().enumerate().map(|(oi, opt)| {
                                            let is_cur = *opt == current_val;
                                            let opt_click = opt.clone();
                                            div()
                                                .id(("lx-lvl-opt", lvl * 30 + oi))
                                                .h(px(26.0))
                                                .px(px(10.0))
                                                .rounded(px(6.0))
                                                .bg(if is_cur {
                                                    p.soft
                                                } else {
                                                    rgba(0x00000000)
                                                })
                                                .hover(|s| s.bg(p.hover))
                                                .flex()
                                                .items_center()
                                                .text_size(px(12.0))
                                                .text_color(if is_cur { p.accent } else { p.ink })
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(LexiconModal::ArchiveLink {
                                                        path,
                                                        open_level,
                                                        ..
                                                    }) = this.lexicon_state.modal.as_mut()
                                                    {
                                                        path[lvl] = opt_click.clone();
                                                        if lvl == 0 {
                                                            let cats = category_names(&path[0]);
                                                            path[1] = cats
                                                                .first()
                                                                .copied()
                                                                .unwrap_or("")
                                                                .to_string();
                                                        }
                                                        path[2].clear();
                                                        *open_level = None;
                                                    }
                                                    cx.notify();
                                                }))
                                                .child(opt.clone())
                                        })),
                                )
                            }),
                    )
                    // 仅保留备注（选填）
                    .child(
                        div()
                            .w_full()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(div().text_size(px(11.5)).text_color(p.sub).child("备注"))
                            .child(
                                div()
                                    .id("lx-m-note")
                                    .w_full()
                                    .min_w(px(0.0))
                                    .min_h(px(32.0))
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(7.0))
                                    .bg(p.well)
                                    .border_1()
                                    .border_color(if note_focused { p.edge } else { p.line })
                                    .text_size(px(12.5))
                                    .cursor_text()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.lexicon_focus_target(
                                            LexiconInputTarget::ArchiveModal(
                                                ArchiveModalField::Note,
                                            ),
                                            window,
                                        );
                                        cx.notify();
                                    }))
                                    .child(if note_empty {
                                        div()
                                            .min_h(px(18.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(2.0))
                                            .when(note_focused, |el| {
                                                el.child(
                                                    div()
                                                        .w(px(1.5))
                                                        .h(px(14.0))
                                                        .bg(p.accent)
                                                        .opacity(if caret_visible {
                                                            1.0
                                                        } else {
                                                            0.0
                                                        }),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .text_color(p.sub)
                                                    .child("补充使用场景或个人理解（选填）"),
                                            )
                                            .into_any_element()
                                    } else {
                                        render_lexicon_wrapped_text(
                                            &nb,
                                            nm.as_deref(),
                                            &na,
                                            note_focused,
                                            caret_visible,
                                            p.ink,
                                            p.accent,
                                            12.5,
                                            18.0,
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(2.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(div().text_size(px(11.5)).text_color(p.sub).child(
                                if *is_edit_only {
                                    "原始回答保持不变"
                                } else {
                                    "同时保留本轮问答"
                                },
                            ))
                            .child(div().flex_1())
                            .child(
                                div()
                                    .id("lx-m-cancel")
                                    .h(px(30.0))
                                    .px(px(12.0))
                                    .rounded(px(6.0))
                                    .hover(|s| s.bg(p.hover))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .text_color(p.sub)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.lexicon_back(window, cx);
                                    }))
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("lx-m-confirm")
                                    .h(px(30.0))
                                    .px(px(14.0))
                                    .rounded(px(6.0))
                                    .bg(p.metal)
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.foot)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.lexicon_commit_archive_modal(window, cx);
                                    }))
                                    .child(if *is_edit_only { "保存修改" } else { "确认关联" }),
                            ),
                    )
                    .into_any_element()
            }
            LexiconModal::RemoveConfirm { term_zh } => {
                let term_del = term_zh.clone();
                div()
                    .w(px(360.0))
                    .p(px(18.0))
                    .rounded(px(10.0))
                    .bg(p.foot)
                    .border_1()
                    .border_color(p.edge)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child(format!("从词库移除「{term_zh}」？")),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(p.sub)
                            .child("这条归档和备注会被移除，原对话仍会保留。"),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("lx-rm-cancel")
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded(px(5.0))
                                    .hover(|s| s.bg(p.hover))
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .text_color(p.sub)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.lexicon_back(window, cx);
                                    }))
                                    .child("取消"),
                            )
                            .child(
                                div()
                                    .id("lx-rm-ok")
                                    .h(px(28.0))
                                    .px(px(12.0))
                                    .rounded(px(5.0))
                                    .bg(p.metal)
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.foot)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.runtime.lexicon.remove_archived(&term_del);
                                        this.lexicon_state.modal = None;
                                        this.lexicon_state.origin_term = None;
                                        this.lexicon_browse(Vec::new(), true, window, cx);
                                        this.toast_success("已移出词库");
                                    }))
                                    .child("移除"),
                            ),
                    )
                    .into_any_element()
            }
            LexiconModal::Citation(r) => {
                let img_path = r.image_path.clone().map(PathBuf::from);
                div()
                    .id("lx-modal-citation-card")
                    .w(px(460.0))
                    .max_h(px(400.0))
                    .p(px(16.0))
                    .rounded(px(10.0))
                    .bg(p.foot)
                    .border_1()
                    .border_color(p.edge)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(14.5))
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(p.ink)
                                    .child("本轮引用"),
                            )
                            .child(
                                div()
                                    .id("lx-cit-close")
                                    .h(px(26.0))
                                    .px(px(9.0))
                                    .rounded(px(5.0))
                                    .bg(p.sel)
                                    .flex()
                                    .items_center()
                                    .text_size(px(12.0))
                                    .text_color(p.ink)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.lexicon_back(window, cx);
                                    }))
                                    .child("关闭"),
                            ),
                    )
                    .when_some(img_path, |col, path| {
                        col.child(
                            img(path)
                                .max_h(px(230.0))
                                .w_full()
                                .object_fit(ObjectFit::Contain)
                                .rounded(px(6.0)),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(p.ink)
                            .child(r.label.clone()),
                    )
                    .when(!r.text.trim().is_empty(), |col| {
                        col.child(
                            div()
                                .p(px(10.0))
                                .rounded(px(6.0))
                                .bg(p.well)
                                .text_size(px(12.5))
                                .line_height(px(19.0))
                                .text_color(p.ink)
                                .child(r.text.clone()),
                        )
                    })
                    .into_any_element()
            }
        };

        div()
            .id("lx-modal-backdrop")
            .absolute()
            .inset_0()
            .bg(p.backdrop)
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.0))
            .child(dialog_box)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lex_text_field_handles_mid_sentence_ime_and_cursor_moves() {
        let mut f = LexTextField::from_str("前面后面");
        // 光标移到「前面」后
        assert!(f.move_left());
        assert!(f.move_left());
        assert_eq!(f.cursor, "前面".len());

        // 中文输入法组合态（preedit）
        f.replace_and_mark(None, "zh");
        assert_eq!(f.text, "前面zh后面");
        assert!(f.marked_range.is_some());

        // IME 上屏替换组合态为汉字，前后文完整不丢字
        f.replace_text(None, "中间");
        assert_eq!(f.text, "前面中间后面");
        assert!(f.marked_range.is_none());
        assert_eq!(f.cursor, "前面中间".len());

        // 退格仅删光标前一个字符
        assert!(f.backspace());
        assert_eq!(f.text, "前面中后面");

        // 句中插入 `@tspy` 并精确移除 mention 区间
        f.replace_text(None, "@tspy");
        assert_eq!(f.text, "前面中@tspy后面");
        let m = detect_mention(&f.text, f.cursor).unwrap();
        assert_eq!(m.query, "tspy");
        let (next, cur) = apply_mention_removal(&f.text, &m);
        assert_eq!(next, "前面中后面");
        assert_eq!(cur, "前面中".len());
    }

    #[test]
    fn palette_and_csv_parsing_support_dark_light_and_multi_projects() {
        let dark = LexPalette::from_theme(NookimTheme::smoked_titanium());
        let light = LexPalette::from_theme(NookimTheme::anodized_silver());
        assert!(dark.is_dark);
        assert!(!light.is_dark);
        assert_ne!(dark.accent, light.accent);

        assert_eq!(
            split_csv_tokens("#印刷风格，字标设计, 印刷风格、#克哩哩"),
            vec!["印刷风格", "字标设计", "克哩哩"]
        );
    }

    #[test]
    fn wrapped_text_and_highlights_maintain_char_boundaries_for_cjk_marked_caret_and_newlines() {
        let accent = rgba(0xe07a5fff);

        fn assert_valid_highlights(
            combined: &str,
            highlights: &[(Range<usize>, gpui::HighlightStyle)],
        ) {
            let mut prev_end = 0usize;
            for (range, _) in highlights {
                assert!(range.start < range.end);
                assert!(range.end <= combined.len());
                assert!(range.start >= prev_end);
                assert!(combined.is_char_boundary(range.start));
                assert!(combined.is_char_boundary(range.end));
                prev_end = range.end;
            }
        }

        let long_before = "克哩哩的黑色字标下面，露出一层错开的朱橙色底版，";
        let long_after = "\n当缩到 16 px 时还要单独放大眼睛比例，这种跨多行的视觉与印刷处理分别叫什么？";
        let (combined, highlights) = build_wrapped_text_and_highlights(
            long_before,
            Some("tao'yin"),
            long_after,
            true,
            true,
            accent,
        );
        assert_valid_highlights(&combined, &highlights);
        assert_eq!(
            combined,
            format!("{long_before}tao'yin▏{long_after}")
        );
        assert_eq!(highlights.len(), 2);
        assert_eq!(&combined[highlights[0].0.clone()], "tao'yin");
        assert!(highlights[0].1.underline.is_some());
        assert_eq!(highlights[0].1.color, Some(accent.into()));
        assert_eq!(&combined[highlights[1].0.clone()], "▏");
        assert!(highlights[1].1.underline.is_none());
        assert_eq!(highlights[1].1.color, Some(accent.into()));

        let (hidden_text, hidden_hl) = build_wrapped_text_and_highlights(
            long_before,
            None,
            long_after,
            true,
            false,
            accent,
        );
        assert_valid_highlights(&hidden_text, &hidden_hl);
        assert_eq!(hidden_text, format!("{long_before}▏{long_after}"));
        assert_eq!(hidden_hl.len(), 1);
        assert_eq!(&hidden_text[hidden_hl[0].0.clone()], "▏");
        let hidden_color = hidden_hl[0].1.color.expect("caret highlight color");
        assert_eq!(hidden_color.a, 0.0);

        let (no_mark_text, no_mark_hl) = build_wrapped_text_and_highlights(
            "第一行中文长句测试\n第二行继续输入",
            None,
            "尾部补充",
            true,
            true,
            accent,
        );
        assert_valid_highlights(&no_mark_text, &no_mark_hl);
        assert_eq!(no_mark_text, "第一行中文长句测试\n第二行继续输入▏尾部补充");
        assert_eq!(no_mark_hl.len(), 1);
        assert_eq!(&no_mark_text[no_mark_hl[0].0.clone()], "▏");

        let (unfocused_text, unfocused_hl) = build_wrapped_text_and_highlights(
            "纯中文无焦点多行\n第二行",
            Some(""),
            "结尾",
            false,
            false,
            accent,
        );
        assert_valid_highlights(&unfocused_text, &unfocused_hl);
        assert_eq!(unfocused_text, "纯中文无焦点多行\n第二行结尾");
        assert!(unfocused_hl.is_empty());
    }
}
