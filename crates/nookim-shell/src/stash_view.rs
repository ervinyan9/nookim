use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, Entity,
    ExternalPaths, FocusHandle, Focusable, InteractiveElement, IntoElement, MouseButton,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point,
    prelude::FluentBuilder, px, size, svg,
};
#[cfg(target_os = "windows")]
use gpui::Point;
#[cfg(not(target_os = "windows"))]
use gpui::{ExternalDragPayload, FileDragPaths};
use mod_stash::{StashHandle, StashItem, StashKind};
use nookim_platform::{DesktopEdge, PlatformHal, configure_edge_drawer_window, create_platform_hal};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::motion::NookimMotion;
use crate::theme::NookimTheme;

const IDLE_TAB_WIDTH: f32 = 6.0;
const IDLE_TAB_HEIGHT: f32 = 64.0;
const HOVER_TAB_WIDTH: f32 = 22.0;
const HOVER_TAB_HEIGHT: f32 = 72.0;
const DRAWER_WIDTH: f32 = 304.0;
const DRAWER_HEIGHT: f32 = 440.0;
const TOAST_DURATION: Duration = Duration::from_millis(1500);

#[derive(Clone)]
struct StashDragPayload {
    label: SharedString,
    paths: Vec<(PathBuf, bool)>,
}

struct StashDragPreview {
    label: SharedString,
    count: usize,
    theme: NookimTheme,
}

impl Render for StashDragPreview {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let text = if self.count > 1 {
            format!("{} 等 {} 个文件", self.label, self.count)
        } else {
            self.label.to_string()
        };
        div()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.selected_border)
            .flex()
            .items_center()
            .gap(px(6.0))
            .max_w(px(220.0))
            .shadow_md()
            .child(
                svg()
                    .path("icons/folder.svg")
                    .size(px(14.0))
                    .flex_shrink_0()
                    .text_color(t.accent_metallic),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(t.text_primary)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .child(text),
            )
    }
}

pub struct StashEdgeWindow {
    focus_handle: FocusHandle,
    raw_window_id: Option<isize>,
    window_handle: Option<AnyWindowHandle>,
    stash: StashHandle,
    platform: Box<dyn PlatformHal>,
    theme: NookimTheme,
    enabled: bool,
    expanded: bool,
    tab_hovered: bool,
    hover_epoch: u64,
    edge: DesktopEdge,
    items: Vec<StashItem>,
    selected_ids: HashSet<String>,
    last_version: u64,
    hint: Option<String>,
    hint_expires_at: Option<Instant>,
    #[cfg(target_os = "windows")]
    pending_win_drag: Option<(Point<gpui::Pixels>, Vec<PathBuf>)>,
}

impl StashEdgeWindow {
    fn new(
        focus_handle: FocusHandle,
        raw_window_id: Option<isize>,
        stash: StashHandle,
        theme: NookimTheme,
        enabled: bool,
    ) -> Self {
        let edge = stash.edge();
        let last_version = stash.version();
        let items = stash.list_active();
        if let Some(id) = raw_window_id {
            configure_edge_drawer_window(id, edge, IDLE_TAB_WIDTH, IDLE_TAB_HEIGHT, enabled);
        }
        Self {
            focus_handle,
            raw_window_id,
            window_handle: None,
            stash,
            platform: create_platform_hal(),
            theme,
            enabled,
            expanded: false,
            tab_hovered: false,
            hover_epoch: 0,
            edge,
            items,
            selected_ids: HashSet::new(),
            last_version,
            hint: None,
            hint_expires_at: None,
            #[cfg(target_os = "windows")]
            pending_win_drag: None,
        }
    }

    pub fn window_handle(&self) -> Option<AnyWindowHandle> {
        self.window_handle
    }

    pub fn set_theme(&mut self, theme: NookimTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn set_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        if !enabled {
            self.expanded = false;
            self.tab_hovered = false;
        }
        self.apply_geometry();
        cx.notify();
    }

    pub fn set_expanded(&mut self, expanded: bool, cx: &mut Context<Self>) {
        if !self.enabled && expanded {
            return;
        }
        if expanded {
            self.reload_items();
        } else {
            self.tab_hovered = false;
        }
        if self.expanded == expanded {
            self.apply_geometry();
            return;
        }
        self.expanded = expanded;
        self.apply_geometry();
        cx.notify();
    }

    pub fn toggle_edge(&mut self, cx: &mut Context<Self>) {
        let next = match self.edge {
            DesktopEdge::Right => DesktopEdge::Left,
            DesktopEdge::Left => DesktopEdge::Right,
        };
        self.edge = next;
        self.stash.set_edge(next);
        self.last_version = self.stash.version();
        self.apply_geometry();
        self.set_hint(match next {
            DesktopEdge::Left => "已停靠到左侧边缘",
            DesktopEdge::Right => "已停靠到右侧边缘",
        });
        cx.notify();
    }

    pub fn sync_from_storage(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        if let Some(exp) = self.hint_expires_at
            && Instant::now() >= exp
        {
            self.hint = None;
            self.hint_expires_at = None;
            dirty = true;
        }
        let ver = self.stash.version();
        if ver != self.last_version {
            let next_edge = self.stash.edge();
            let edge_changed = next_edge != self.edge;
            self.edge = next_edge;
            self.last_version = ver;
            self.reload_items();
            if edge_changed {
                self.apply_geometry();
            }
            dirty = true;
        }
        if dirty {
            cx.notify();
        }
    }

    fn reload_items(&mut self) {
        self.items = self.stash.list_active();
        let active_ids: HashSet<&str> = self.items.iter().map(|i| i.id.as_str()).collect();
        self.selected_ids.retain(|id| active_ids.contains(id.as_str()));
        self.last_version = self.stash.version();
    }

    fn apply_geometry(&self) {
        if let Some(id) = self.raw_window_id {
            let (w, h) = if self.expanded {
                (DRAWER_WIDTH, DRAWER_HEIGHT)
            } else if self.tab_hovered {
                (HOVER_TAB_WIDTH, HOVER_TAB_HEIGHT)
            } else {
                (IDLE_TAB_WIDTH, IDLE_TAB_HEIGHT)
            };
            configure_edge_drawer_window(id, self.edge, w, h, self.enabled);
        }
    }

    fn set_hint(&mut self, message: impl Into<String>) {
        self.hint = Some(message.into());
        self.hint_expires_at = Some(Instant::now() + TOAST_DURATION);
    }

    fn handle_external_drop(&mut self, paths: &ExternalPaths, cx: &mut Context<Self>) {
        let incoming: Vec<PathBuf> = paths.paths().to_vec();
        if incoming.is_empty() {
            return;
        }
        let count = incoming.len();
        self.stash.add_files(incoming, None);
        self.reload_items();
        if !self.expanded {
            self.expanded = true;
            self.apply_geometry();
        }
        self.set_hint(if count == 1 {
            "已存入 1 个文件".to_string()
        } else {
            format!("已存入 {count} 个文件")
        });
        cx.notify();
    }

    fn valid_file_items(&self) -> Vec<(String, PathBuf, String)> {
        self.items
            .iter()
            .filter_map(|it| match &it.kind {
                StashKind::File { path } if path.exists() => {
                    Some((it.id.clone(), path.clone(), it.title.clone()))
                }
                _ => None,
            })
            .collect()
    }

    fn drag_payload_for_item(&self, item: &StashItem, path: &Path) -> StashDragPayload {
        if self.selected_ids.contains(&item.id) && self.selected_ids.len() > 1 {
            let mut paths = Vec::new();
            let mut first_label = item.title.clone();
            for (id, p, title) in self.valid_file_items() {
                if self.selected_ids.contains(&id) {
                    if paths.is_empty() {
                        first_label = title;
                    }
                    let is_dir = p.is_dir();
                    paths.push((p, is_dir));
                }
            }
            if !paths.is_empty() {
                return StashDragPayload {
                    label: first_label.into(),
                    paths,
                };
            }
        }
        StashDragPayload {
            label: item.title.clone().into(),
            paths: vec![(path.to_path_buf(), path.is_dir())],
        }
    }

    fn batch_drag_payload(&self) -> Option<StashDragPayload> {
        let valid = self.valid_file_items();
        if valid.is_empty() {
            return None;
        }
        let chosen: Vec<_> = if !self.selected_ids.is_empty() {
            valid
                .into_iter()
                .filter(|(id, _, _)| self.selected_ids.contains(id))
                .collect()
        } else {
            valid
        };
        let first_label = chosen.first()?.2.clone();
        let paths = chosen
            .into_iter()
            .map(|(_, p, _)| {
                let is_dir = p.is_dir();
                (p, is_dir)
            })
            .collect();
        Some(StashDragPayload {
            label: first_label.into(),
            paths,
        })
    }

    fn render_collapsed_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_right = self.edge == DesktopEdge::Right;
        let count = self.items.len();
        let chevron = if is_right {
            "icons/chevron-left.svg"
        } else {
            "icons/chevron-right.svg"
        };
        let border_accent = t.selected_border;
        let hovered = self.tab_hovered;
        let epoch = self.hover_epoch;

        let inner = if hovered {
            div()
                .w(px(20.0))
                .h(px(64.0))
                .bg(t.elevated_bg)
                .border_t_1()
                .border_b_1()
                .when(is_right, |el| el.border_l_1().rounded_l(px(8.0)))
                .when(!is_right, |el| el.border_r_1().rounded_r(px(8.0)))
                .border_color(t.window_border)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .child(
                    svg()
                        .path(chevron)
                        .size(px(11.5))
                        .text_color(t.text_primary),
                )
                .when(count > 0, |el| {
                    el.child(
                        div()
                            .min_w(px(14.0))
                            .h(px(14.0))
                            .px(px(3.0))
                            .rounded_full()
                            .bg(t.selected_bg)
                            .border_1()
                            .border_color(t.selected_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(9.0))
                            .text_color(t.text_primary)
                            .child(count.min(99).to_string()),
                    )
                })
                .with_animation(
                    ("stash-tab-reveal", epoch),
                    NookimMotion::popover_animation(),
                    move |el, v| {
                        let slide = (1.0 - v) * 4.0;
                        let el = el.opacity(0.45 + 0.55 * v);
                        if is_right {
                            el.mr(px(-slide))
                        } else {
                            el.ml(px(-slide))
                        }
                    },
                )
                .into_any_element()
        } else {
            div()
                .w(px(3.0))
                .h(px(36.0))
                .when(is_right, |el| el.rounded_l(px(2.0)))
                .when(!is_right, |el| el.rounded_r(px(2.0)))
                .bg(if count > 0 {
                    t.accent_metallic
                } else {
                    t.text_muted
                })
                .opacity(if count > 0 { 0.72 } else { 0.34 })
                .into_any_element()
        };

        div()
            .id("stash-edge-tab")
            .size_full()
            .flex()
            .items_center()
            .when(is_right, |el| el.justify_end())
            .when(!is_right, |el| el.justify_start())
            .cursor_pointer()
            .on_hover(cx.listener(|this, is_hovered: &bool, _window, cx| {
                if this.expanded || this.tab_hovered == *is_hovered {
                    return;
                }
                this.tab_hovered = *is_hovered;
                if *is_hovered {
                    this.hover_epoch = this.hover_epoch.wrapping_add(1);
                }
                this.apply_geometry();
                cx.notify();
            }))
            .drag_over::<ExternalPaths>(move |s, _, _, _| {
                s.bg(t.selected_bg).border_color(border_accent)
            })
            .on_drag_move::<ExternalPaths>(cx.listener(|this, _evt, _window, cx| {
                if !this.expanded {
                    this.expanded = true;
                    this.tab_hovered = false;
                    this.apply_geometry();
                    cx.notify();
                }
            }))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths, _window, cx| {
                this.handle_external_drop(paths, cx);
            }))
            .on_click(cx.listener(|this, _, _window, cx| {
                this.set_expanded(true, cx);
            }))
            .child(inner)
            .into_any_element()
    }

    fn render_expanded_drawer(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_right = self.edge == DesktopEdge::Right;
        let count = self.items.len();
        let valid_files = self.valid_file_items();
        let collapse_icon = if is_right {
            "icons/chevron-right.svg"
        } else {
            "icons/chevron-left.svg"
        };
        let dock_tip = if is_right {
            "左"
        } else {
            "右"
        };

        let header = div()
            .h(px(40.0))
            .px(px(11.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        svg()
                            .path("icons/folder.svg")
                            .size(px(14.0))
                            .text_color(t.accent_metallic),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_primary)
                            .child("暂存格"),
                    )
                    .when(count > 0, |el| {
                        el.child(
                            div()
                                .px(px(5.0))
                                .py(px(1.0))
                                .rounded(px(6.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .text_size(px(10.0))
                                .text_color(t.text_muted)
                                .child(count.to_string()),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id("stash-flip-edge")
                            .h(px(22.0))
                            .px(px(6.0))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .text_size(px(10.0))
                            .text_color(t.text_muted)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selected_bg).text_color(t.text_primary))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_edge(cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/split.svg")
                                    .size(px(11.0))
                                    .text_color(t.text_muted),
                            )
                            .child(dock_tip),
                    )
                    .child(
                        div()
                            .id("stash-edge-clip")
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selected_bg).border_color(t.selected_border))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Ok(Some(text)) = this.platform.read_clipboard_text()
                                    && !text.trim().is_empty()
                                {
                                    this.stash.add_text(text, None);
                                    this.reload_items();
                                    this.set_hint("已暂存剪贴板文本");
                                } else {
                                    this.set_hint("剪贴板暂无可暂存文本");
                                }
                                cx.notify();
                            }))
                            .child(
                                svg()
                                    .path("icons/clipboard.svg")
                                    .size(px(12.0))
                                    .text_color(t.text_primary),
                            ),
                    )
                    .when(count > 0, |row| {
                        row.child(
                            div()
                                .id("stash-edge-clear")
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(5.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.selected_bg))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stash.clear();
                                    this.selected_ids.clear();
                                    this.reload_items();
                                    this.set_hint("已清空暂存格（原文件未删）");
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/trash.svg")
                                        .size(px(12.0))
                                        .text_color(t.signal_err),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("stash-edge-collapse")
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(t.selected_bg).border_color(t.selected_border))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_expanded(false, cx);
                            }))
                            .child(
                                svg()
                                    .path(collapse_icon)
                                    .size(px(12.0))
                                    .text_color(t.text_primary),
                            ),
                    ),
            );

        let body: AnyElement = if self.items.is_empty() {
            div()
                .flex_1()
                .m(px(10.0))
                .rounded(px(10.0))
                .border_1()
                .border_dashed()
                .border_color(t.keycap_border)
                .bg(t.footer_bg)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded(px(10.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path("icons/plus.svg")
                                .size(px(18.0))
                                .text_color(t.accent_metallic),
                        ),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.text_primary)
                        .child("将文件拖到这里暂存"),
                )
                .child(
                    div()
                        .px(px(18.0))
                        .text_size(px(10.5))
                        .text_color(t.text_muted)
                        .child("需要时直接拖到其他应用 · 不删原文件"),
                )
                .into_any_element()
        } else {
            div()
                .id("stash-edge-scroll")
                .flex_1()
                .min_h(px(0.0))
                .p(px(10.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(
                    self.items
                        .iter()
                        .enumerate()
                        .map(|(idx, item)| self.render_item_card(idx, item, cx)),
                )
                .into_any_element()
        };

        let multi_footer = if valid_files.len() >= 2 {
            let selected_valid_count = valid_files
                .iter()
                .filter(|(id, _, _)| self.selected_ids.contains(id))
                .count();
            let all_selected = selected_valid_count == valid_files.len();
            let drag_label = if selected_valid_count > 0 {
                format!("拖出已选 ({selected_valid_count})")
            } else {
                format!("拖出全部 ({})", valid_files.len())
            };
            let batch_payload = self.batch_drag_payload();
            #[cfg(target_os = "windows")]
            let batch_paths_win: Vec<PathBuf> = batch_payload
                .as_ref()
                .map(|p| p.paths.iter().map(|(pb, _)| pb.clone()).collect())
                .unwrap_or_default();

            let mut drag_pill = div()
                .id("stash-batch-drag")
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .bg(t.selected_bg)
                .border_1()
                .border_color(t.selected_border)
                .text_size(px(11.0))
                .text_color(t.text_primary)
                .cursor_grab()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(
                    svg()
                        .path("icons/layers.svg")
                        .size(px(12.0))
                        .text_color(t.accent_metallic),
                )
                .child(drag_label);

            if let Some(payload) = batch_payload {
                #[cfg(not(target_os = "windows"))]
                {
                    let theme_copy = t;
                    drag_pill = drag_pill
                        .on_drag(payload, move |p: &StashDragPayload, _, _, cx| {
                            cx.new(|_| StashDragPreview {
                                label: p.label.clone(),
                                count: p.paths.len(),
                                theme: theme_copy,
                            })
                        })
                        .external_drag_payload(|p: &StashDragPayload, _, _| {
                            Some(ExternalDragPayload::Files(FileDragPaths::new(
                                p.paths.clone(),
                            )))
                        });
                }
                #[cfg(target_os = "windows")]
                {
                    let _ = payload;
                    drag_pill = drag_pill.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, evt: &gpui::MouseDownEvent, _, _cx| {
                            this.pending_win_drag = Some((evt.position, batch_paths_win.clone()));
                        }),
                    );
                }
            }

            Some(
                div()
                    .h(px(36.0))
                    .px(px(10.0))
                    .flex_shrink_0()
                    .border_t_1()
                    .border_color(t.hairline)
                    .bg(t.footer_bg)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("stash-select-all")
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .cursor_pointer()
                            .hover(|s| s.text_color(t.text_primary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if all_selected {
                                    this.selected_ids.clear();
                                } else {
                                    this.selected_ids = this
                                        .valid_file_items()
                                        .into_iter()
                                        .map(|(id, _, _)| id)
                                        .collect();
                                }
                                cx.notify();
                            }))
                            .child(if all_selected { "取消全选" } else { "全选文件" }),
                    )
                    .child(drag_pill),
            )
        } else {
            None
        };

        let hint_strip = self.hint.as_ref().map(|msg| {
            div()
                .px(px(10.0))
                .py(px(5.0))
                .flex_shrink_0()
                .border_t_1()
                .border_color(t.hairline)
                .bg(t.footer_bg)
                .text_size(px(10.5))
                .text_color(t.accent_metallic)
                .overflow_hidden()
                .whitespace_nowrap()
                .child(msg.clone())
        });

        let drop_border = t.accent_metallic;
        let drawer = div()
            .id("stash-edge-drawer")
            .size_full()
            .bg(t.window_bg)
            .border_t_1()
            .border_b_1()
            .when(is_right, |el| el.border_l_1().rounded_l(px(12.0)))
            .when(!is_right, |el| el.border_r_1().rounded_r(px(12.0)))
            .border_color(t.window_border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(drop_border).bg(t.selected_bg))
            .on_drop::<ExternalPaths>(cx.listener(|this, paths, _, cx| {
                this.handle_external_drop(paths, cx);
            }))
            .when(cfg!(target_os = "windows"), |el| {
                #[cfg(target_os = "windows")]
                {
                    el.on_mouse_move(cx.listener(|this, evt: &gpui::MouseMoveEvent, _, cx| {
                        if let Some((start, paths)) = this.pending_win_drag.clone() {
                            if evt.pressed_button != Some(MouseButton::Left) {
                                this.pending_win_drag = None;
                                return;
                            }
                            let dx = f32::from(evt.position.x - start.x);
                            let dy = f32::from(evt.position.y - start.y);
                            if (dx * dx + dy * dy) >= 25.0 {
                                this.pending_win_drag = None;
                                let raw = this.raw_window_id.unwrap_or(0);
                                if let Err(err) =
                                    nookim_platform::start_native_file_drag(raw, &paths)
                                {
                                    this.set_hint(format!("拖出失败：{err}"));
                                    cx.notify();
                                }
                            }
                        }
                    }))
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, _, _, _| {
                            this.pending_win_drag = None;
                        }),
                    )
                }
                #[cfg(not(target_os = "windows"))]
                {
                    el
                }
            })
            .child(header)
            .child(body)
            .when_some(multi_footer, |el, footer| el.child(footer))
            .when_some(hint_strip, |el, strip| el.child(strip));

        drawer.into_any_element()
    }

    fn render_item_card(&self, idx: usize, item: &StashItem, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let id_str = item.id.clone();
        let is_selected = self.selected_ids.contains(&id_str);
        let title: SharedString = item.title.clone().into();

        match &item.kind {
            StashKind::File { path } => {
                let exists = path.exists();
                let parent_hint = short_parent_label(path, exists);
                let path_copy = path.to_string_lossy().to_string();
                let reveal_target = path.parent().unwrap_or(path).to_string_lossy().to_string();
                let id_toggle = id_str.clone();
                let id_rm = id_str.clone();
                let payload = exists.then(|| self.drag_payload_for_item(item, path));
                #[cfg(target_os = "windows")]
                let win_drag_paths: Vec<PathBuf> = payload
                    .as_ref()
                    .map(|p| p.paths.iter().map(|(pb, _)| pb.clone()).collect())
                    .unwrap_or_default();

                let mut card = div()
                    .id(("stash-card", idx))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(if is_selected {
                        t.selected_bg
                    } else {
                        t.elevated_bg
                    })
                    .border_1()
                    .border_color(if is_selected {
                        t.selected_border
                    } else {
                        t.hairline
                    })
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .when(exists, |el| el.cursor_grab())
                    .hover(|s| s.border_color(t.selected_border));

                if let Some(drag_payload) = payload {
                    #[cfg(not(target_os = "windows"))]
                    {
                        let theme_copy = t;
                        card = card
                            .on_drag(drag_payload, move |p: &StashDragPayload, _, _, cx| {
                                cx.new(|_| StashDragPreview {
                                    label: p.label.clone(),
                                    count: p.paths.len(),
                                    theme: theme_copy,
                                })
                            })
                            .external_drag_payload(|p: &StashDragPayload, _, _| {
                                Some(ExternalDragPayload::Files(FileDragPaths::new(
                                    p.paths.clone(),
                                )))
                            });
                    }
                    #[cfg(target_os = "windows")]
                    {
                        let _ = drag_payload;
                        card = card.on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, evt: &gpui::MouseDownEvent, _, _cx| {
                                this.pending_win_drag =
                                    Some((evt.position, win_drag_paths.clone()));
                            }),
                        );
                    }
                }

                card.when(exists, |el| {
                    el.child(
                        div()
                            .id(("stash-check", idx))
                            .w(px(15.0))
                            .h(px(15.0))
                            .flex_shrink_0()
                            .rounded(px(4.0))
                            .bg(if is_selected {
                                t.accent_metallic
                            } else {
                                t.keycap_bg
                            })
                            .border_1()
                            .border_color(if is_selected {
                                t.accent_metallic
                            } else {
                                t.keycap_border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                if !this.selected_ids.remove(&id_toggle) {
                                    this.selected_ids.insert(id_toggle.clone());
                                }
                                cx.notify();
                            }))
                            .when(is_selected, |box_el| {
                                box_el.child(
                                    svg()
                                        .path("icons/check.svg")
                                        .size(px(10.0))
                                        .text_color(t.window_bg),
                                )
                            }),
                    )
                })
                .child(
                    svg()
                        .path(if exists {
                            "icons/folder.svg"
                        } else {
                            "icons/alert-triangle.svg"
                        })
                        .size(px(16.0))
                        .flex_shrink_0()
                        .text_color(if exists {
                            t.accent_metallic
                        } else {
                            t.signal_err
                        }),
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
                                .text_size(px(11.5))
                                .text_color(t.text_primary)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(10.0))
                                .text_color(if exists { t.text_muted } else { t.signal_err })
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(parent_hint),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(3.0))
                        .when(exists, |acts| {
                            acts.child(
                                div()
                                    .id(("stash-card-dir", idx))
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.selected_bg))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.platform.open_external(&reveal_target);
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/external-link.svg")
                                            .size(px(10.5))
                                            .text_color(t.text_muted),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id(("stash-card-cp", idx))
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.selected_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let _ = this.platform.copy_text(&path_copy);
                                    this.set_hint("已复制路径");
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/copy.svg")
                                        .size(px(10.5))
                                        .text_color(t.text_muted),
                                ),
                        )
                        .child(
                            div()
                                .id(("stash-card-rm", idx))
                                .w(px(20.0))
                                .h(px(20.0))
                                .rounded(px(4.0))
                                .bg(t.keycap_bg)
                                .border_1()
                                .border_color(t.keycap_border)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(t.selected_bg))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.stash.remove(&id_rm);
                                    this.reload_items();
                                    this.set_hint("已移除（原文件未删除）");
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(10.5))
                                        .text_color(t.signal_err),
                                ),
                        ),
                )
                .into_any_element()
            }
            StashKind::Text { content } => {
                let copy_text = content.clone();
                let preview = content
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .take(2)
                    .collect::<Vec<_>>()
                    .join(" ");
                let preview_short: String = preview.chars().take(60).collect();
                let id_rm = id_str;

                div()
                    .id(("stash-text-card", idx))
                    .p(px(8.0))
                    .rounded(px(8.0))
                    .bg(t.elevated_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        svg()
                            .path("icons/clipboard.svg")
                            .size(px(14.0))
                            .flex_shrink_0()
                            .text_color(t.text_muted),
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
                                    .text_size(px(11.5))
                                    .text_color(t.text_primary)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .text_color(t.text_muted)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .child(preview_short),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .id(("stash-text-cp", idx))
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.selected_bg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.platform.copy_text(&copy_text);
                                        this.set_hint("已复制文本");
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/copy.svg")
                                            .size(px(10.5))
                                            .text_color(t.text_muted),
                                    ),
                            )
                            .child(
                                div()
                                    .id(("stash-text-rm", idx))
                                    .w(px(20.0))
                                    .h(px(20.0))
                                    .rounded(px(4.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(t.selected_bg))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.stash.remove(&id_rm);
                                        this.reload_items();
                                        this.set_hint("已移除文本");
                                        cx.notify();
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/x.svg")
                                            .size(px(10.5))
                                            .text_color(t.signal_err),
                                    ),
                            ),
                    )
                    .into_any_element()
            }
        }
    }
}

impl Focusable for StashEdgeWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for StashEdgeWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.expanded {
            self.render_expanded_drawer(cx)
        } else {
            self.render_collapsed_tab(cx)
        }
    }
}

fn short_parent_label(path: &Path, exists: bool) -> String {
    if !exists {
        return "原文件已移动或删除".into();
    }
    let parent = path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str());
    match parent {
        Some(name) if !name.is_empty() => format!("…/{name}"),
        _ => path
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| "本地文件".into()),
    }
}

fn raw_window_id_of(window: &Window) -> Option<isize> {
    <Window as HasWindowHandle>::window_handle(window)
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
            RawWindowHandle::AppKit(appkit) => Some(appkit.ns_view.as_ptr() as isize),
            _ => None,
        })
}

pub fn open_stash_edge_window(
    stash: StashHandle,
    theme: NookimTheme,
    enabled: bool,
    cx: &mut App,
    on_ready: impl FnOnce(Entity<StashEdgeWindow>, &mut App) + 'static,
) {
    let options = WindowOptions {
        kind: WindowKind::PopUp,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(IDLE_TAB_WIDTH), px(IDLE_TAB_HEIGHT)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Transparent,
        focus: false,
        show: enabled,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };

    let mut on_ready = Some(on_ready);
    cx.open_window(options, move |window, cx| {
        let raw_id = raw_window_id_of(window);
        let handle = Window::window_handle(window);
        let focus_handle = cx.focus_handle();
        let entity = cx.new(|_| StashEdgeWindow::new(focus_handle, raw_id, stash, theme, enabled));
        entity.update(cx, |view, _| {
            view.window_handle = Some(handle);
        });
        if let Some(cb) = on_ready.take() {
            cb(entity.clone(), cx);
        }
        entity
    })
    .detach();
}
