use gpui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, rgba, svg,
};
use mod_proc::{format_memory_mb, is_web_entry, shorten_home_text};
use nookim_sdk::Payload;

use crate::assets::resolve_icon_path;
use crate::theme::ThemeMode;
use crate::window::{
    NookimWindow, PROC_TAB_BAR_HEIGHT, ProcFilterTab, parse_proc_row, truncate_chars,
};

const LEFT_LIST_WIDTH: f32 = 286.0;
const MAX_PORT_CHIPS: usize = 10;

impl NookimWindow {
    pub(crate) fn render_proc_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_light = matches!(t.mode, ThemeMode::AnodizedSilver);
        let mono_font: SharedString = if cfg!(target_os = "macos") {
            "Menlo".into()
        } else {
            "Consolas".into()
        };

        let tabs = [
            ProcFilterTab::Listening,
            ProcFilterTab::Heavy,
            ProcFilterTab::All,
        ];
        let active_pill_bg = if is_light { t.elevated_bg } else { t.keycap_bg };
        let track_bg = if is_light { t.footer_bg } else { t.elevated_bg };
        let hover_btn_bg = if is_light { t.elevated_bg } else { t.selected_bg };
        let count_text: SharedString = format!("{} 项", self.hits.len()).into();

        let toolbar = div()
            .h(px(PROC_TAB_BAR_HEIGHT))
            .flex_shrink_0()
            .px(px(12.0))
            .border_b_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .p(px(2.5))
                    .rounded(px(7.0))
                    .bg(track_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .children(tabs.into_iter().enumerate().map(|(idx, tab)| {
                        let active = self.proc_filter_tab == tab;
                        div()
                            .id(("proc-tab", idx))
                            .h(px(23.0))
                            .px(px(10.0))
                            .rounded(px(5.0))
                            .bg(if active {
                                active_pill_bg
                            } else {
                                rgba(0x00000000)
                            })
                            .border_1()
                            .border_color(if active {
                                t.keycap_border
                            } else {
                                rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .font_weight(if active {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active {
                                t.text_primary
                            } else {
                                t.text_muted
                            })
                            .cursor_pointer()
                            .when(!active, |el| {
                                el.hover(move |s| s.text_color(t.text_primary))
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.set_proc_filter_tab(tab, window, cx);
                            }))
                            .child(tab.label())
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .font_family(mono_font.clone())
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .child(count_text),
                    )
                    .child(
                        div()
                            .id("proc-btn-refresh")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_btn_bg))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.execute_module_action(
                                    "builtin.proc",
                                    "refresh",
                                    Payload::Empty,
                                    window,
                                    cx,
                                );
                            }))
                            .child(
                                svg()
                                    .path("icons/refresh.svg")
                                    .size(px(13.5))
                                    .text_color(t.text_muted),
                            ),
                    ),
            );

        if self.hits.is_empty() {
            return div()
                .flex_1()
                .min_h(px(0.0))
                .flex()
                .flex_col()
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .px(px(16.0))
                        .py(px(18.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child("未找到匹配的进程 · 可切换「全部」或退格返回总览"),
                )
                .into_any_element();
        }

        let sel_idx = self.selected.min(self.hits.len().saturating_sub(1));
        let row_hover_bg = if is_light {
            rgba(0xffffff78)
        } else {
            rgba(0xebf0f80a)
        };

        // 左栏：纯净主列表（仅保留 图标 + 端口/名称 + 单列内存，零次要噪音）
        let left_list = div()
            .id("proc-hits-scroll")
            .w(px(LEFT_LIST_WIDTH))
            .h_full()
            .min_h(px(0.0))
            .px(px(7.0))
            .pt(px(7.0))
            .pb(px(10.0))
            .border_r_1()
            .border_color(t.hairline)
            .overflow_y_scroll()
            .track_scroll(&self.launcher_scroll_handle)
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(self.hits.iter().enumerate().map(|(idx, hit)| {
                let is_sel = idx == sel_idx;
                let is_row_confirming = is_sel
                    && self
                        .pending_confirm
                        .as_ref()
                        .is_some_and(|p| p.module_id == hit.module_id);
                let bg = if is_sel {
                    t.selected_bg
                } else {
                    rgba(0x00000000)
                };
                let border = if is_row_confirming {
                    if is_light {
                        rgba(0xb91c1c36)
                    } else {
                        rgba(0xfca5a53d)
                    }
                } else if is_sel {
                    if is_light {
                        t.keycap_border
                    } else {
                        t.selected_border
                    }
                } else {
                    rgba(0x00000000)
                };

                let parsed = parse_proc_row(hit);
                let icon_path = resolve_icon_path(&hit.icon);
                let name_txt: SharedString = truncate_chars(&parsed.name, 22).into();
                let mem_txt: SharedString = parsed.memory.unwrap_or_default().into();
                let is_heavy_mem = parsed.is_heavy_mem;

                div()
                    .id(("hit-row", idx))
                    .relative()
                    .flex_shrink_0()
                    .h(px(36.0))
                    .pl(px(12.0))
                    .pr(px(9.0))
                    .rounded(px(7.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .overflow_hidden()
                    .cursor_pointer()
                    .when(!is_sel, |el| el.hover(move |s| s.bg(row_hover_bg)))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.selected == idx {
                            this.run_selected(window, cx);
                        } else {
                            this.selected = idx;
                            this.pending_confirm = None;
                            cx.notify();
                        }
                    }))
                    .when(is_sel, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(3.5))
                                .w(px(2.5))
                                .h(px(14.0))
                                .rounded(px(1.5))
                                .bg(if is_row_confirming {
                                    t.signal_err
                                } else {
                                    t.accent_metallic
                                }),
                        )
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(7.5))
                            .child(
                                svg()
                                    .path(icon_path)
                                    .flex_shrink_0()
                                    .size(px(14.5))
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    }),
                            )
                            .when_some(parsed.port, |el, port_str| {
                                let p_txt: SharedString = port_str.into();
                                el.child(
                                    div()
                                        .w(px(52.0))
                                        .flex_shrink_0()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(p_txt),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .text_size(px(12.5))
                                    .font_weight(if is_sel {
                                        FontWeight::MEDIUM
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .text_color(t.text_primary)
                                    .whitespace_nowrap()
                                    .child(name_txt),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(mono_font.clone())
                            .text_size(px(11.0))
                            .font_weight(if is_heavy_mem {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if is_heavy_mem {
                                t.text_primary
                            } else {
                                t.text_muted
                            })
                            .whitespace_nowrap()
                            .child(mem_txt),
                    )
            }));

        // 右栏：进程详情检视面板（承接全部端口、PID/CPU/内存、完整目录与启动命令）
        let right_inspector = if let Some(hit) = self.hits.get(sel_idx) {
            let parsed = parse_proc_row(hit);
            let icon_path = resolve_icon_path(&hit.icon);
            let pid_num = hit
                .id
                .strip_prefix("proc.")
                .and_then(|s| s.parse::<u32>().ok());
            let entry_opt = pid_num.and_then(|p| self.runtime.proc.entry_by_pid(p));

            let title_str: SharedString = parsed.name.clone().into();
            let runtime_badge: Option<String> = parsed.runtime.clone().or_else(|| {
                entry_opt.as_ref().and_then(|e| {
                    let short = e.name.strip_suffix(".exe").unwrap_or(&e.name);
                    (!short.is_empty() && !short.eq_ignore_ascii_case(&parsed.name))
                        .then(|| short.to_string())
                })
            });
            let is_orphan = entry_opt
                .as_ref()
                .map(|e| e.is_orphan)
                .unwrap_or(parsed.is_orphan);

            let pid_val: String = entry_opt
                .as_ref()
                .map(|e| e.pid.to_string())
                .or_else(|| {
                    parsed
                        .pid
                        .as_deref()
                        .and_then(|s| s.strip_prefix("PID "))
                        .map(str::to_string)
                })
                .unwrap_or_else(|| "—".into());
            let mem_val: SharedString = entry_opt
                .as_ref()
                .map(|e| format_memory_mb(e.memory_mb))
                .or(parsed.memory)
                .unwrap_or_else(|| "—".into())
                .into();
            let cpu_val: SharedString = entry_opt
                .as_ref()
                .map(|e| format!("{:.1}%", e.cpu_percent))
                .unwrap_or_else(|| "—".into())
                .into();

            let ports: Vec<u16> = entry_opt
                .as_ref()
                .map(|e| e.ports.clone())
                .unwrap_or_else(|| {
                    parsed
                        .port
                        .as_deref()
                        .and_then(|p| p.strip_prefix(':'))
                        .and_then(|p| p.parse::<u16>().ok())
                        .into_iter()
                        .collect()
                });

            let localhost_url = hit.inline_answer.clone();

            let raw_cwd: Option<String> = entry_opt
                .as_ref()
                .and_then(|e| e.cwd.clone())
                .or_else(|| {
                    hit.secondary_actions
                        .iter()
                        .find_map(|a| a.id.strip_prefix("open_cwd::"))
                        .map(str::to_string)
                })
                .filter(|dir| {
                    let tr = dir.trim();
                    !tr.is_empty() && tr != "/"
                });

            let raw_cmd: Option<String> = entry_opt.as_ref().and_then(|e| {
                let cmd = e.cmd_line.trim();
                if !cmd.is_empty() {
                    Some(cmd.to_string())
                } else {
                    let exe = e.exe_path.trim();
                    (!exe.is_empty()).then(|| exe.to_string())
                }
            });

            let pid_for_copy = pid_val.clone();
            let cell_hover_bg = if is_light { t.window_bg } else { t.selected_bg };

            div()
                .id("proc-detail-scroll")
                .flex_1()
                .h_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .p(px(14.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(11.0))
                // 1. 头部：服务名称 + 运行时短签 + 快捷打开按钮
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .w(px(26.0))
                                        .h(px(26.0))
                                        .rounded(px(6.5))
                                        .bg(t.elevated_bg)
                                        .border_1()
                                        .border_color(t.hairline)
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(icon_path)
                                                .size(px(14.0))
                                                .text_color(t.accent_metallic),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .text_size(px(14.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(title_str),
                                )
                                .when_some(runtime_badge, |el, rt| {
                                    let rt_txt: SharedString = truncate_chars(&rt, 18).into();
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .h(px(19.0))
                                            .px(px(6.5))
                                            .rounded(px(4.5))
                                            .bg(t.keycap_bg)
                                            .border_1()
                                            .border_color(t.keycap_border)
                                            .flex()
                                            .items_center()
                                            .font_family(mono_font.clone())
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .whitespace_nowrap()
                                            .child(rt_txt),
                                    )
                                })
                                .when(is_orphan, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .h(px(19.0))
                                            .px(px(6.0))
                                            .rounded(px(4.5))
                                            .border_1()
                                            .border_color(t.keycap_border)
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.5))
                                            .text_color(t.text_primary)
                                            .child("孤儿"),
                                    )
                                }),
                        )
                        .when_some(localhost_url, |el, url| {
                            el.child(
                                div()
                                    .id("proc-detail-open-web")
                                    .flex_shrink_0()
                                    .h(px(25.0))
                                    .px(px(8.5))
                                    .rounded(px(6.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.5))
                                    .text_size(px(11.0))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(cell_hover_bg))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let _ = this.runtime.platform.open_external(&url);
                                        this.hide_window(false, window, cx);
                                    }))
                                    .child(
                                        svg()
                                            .path("icons/external-link.svg")
                                            .size(px(11.5))
                                            .text_color(t.accent_metallic),
                                    )
                                    .child("打开"),
                            )
                        }),
                )
                // 2. 三格指标卡：PID（点击复制） · 内存 · CPU
                .child(
                    div()
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .p(px(3.0))
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .id("proc-detail-copy-pid")
                                .flex_1()
                                .px(px(9.0))
                                .py(px(5.0))
                                .rounded(px(5.5))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(cell_hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if pid_for_copy != "—" {
                                        this.runtime.clipboard.mark_self_copied(&pid_for_copy);
                                        let _ = this.runtime.platform.copy_text(&pid_for_copy);
                                        this.toast_success("已复制 PID");
                                        cx.notify();
                                    }
                                }))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(t.text_muted)
                                        .child("PID"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(SharedString::from(pid_val)),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(t.hairline))
                        .child(
                            div()
                                .flex_1()
                                .px(px(10.0))
                                .py(px(5.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(t.text_muted)
                                        .child("内存"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(mem_val),
                                ),
                        )
                        .child(div().w(px(1.0)).h(px(24.0)).bg(t.hairline))
                        .child(
                            div()
                                .flex_1()
                                .px(px(10.0))
                                .py(px(5.0))
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(t.text_muted)
                                        .child("CPU"),
                                )
                                .child(
                                    div()
                                        .font_family(mono_font.clone())
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(cpu_val),
                                ),
                        ),
                )
                // 3. 监听端口胶囊组（展示全部真实端口，点击即复制对应地址）
                .when(!ports.is_empty(), |col| {
                    let total_ports = ports.len();
                    let extra_hidden = total_ports.saturating_sub(MAX_PORT_CHIPS);
                    let port_hint: SharedString = if total_ports > 1 {
                        format!("共 {total_ports} 个 · 点击复制").into()
                    } else {
                        "点击复制".into()
                    };
                    let entry_for_ports = entry_opt.clone();

                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.5))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .child("监听端口"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .text_color(t.text_muted)
                                            .opacity(0.75)
                                            .child(port_hint),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(5.0))
                                    .children(
                                        ports.into_iter().take(MAX_PORT_CHIPS).enumerate().map(
                                            |(p_idx, port_num)| {
                                                let is_primary_port = p_idx == 0;
                                                let is_web = entry_for_ports
                                                    .as_ref()
                                                    .is_some_and(|e| is_web_entry(e, port_num));
                                                let copy_addr = if is_web {
                                                    format!("http://localhost:{port_num}")
                                                } else {
                                                    format!("localhost:{port_num}")
                                                };
                                                let chip_label: SharedString =
                                                    format!(":{port_num}").into();

                                                div()
                                                    .id(("proc-port-chip", p_idx))
                                                    .h(px(23.0))
                                                    .px(px(8.0))
                                                    .rounded(px(5.5))
                                                    .bg(t.elevated_bg)
                                                    .border_1()
                                                    .border_color(if is_primary_port {
                                                        t.keycap_border
                                                    } else {
                                                        t.hairline
                                                    })
                                                    .flex()
                                                    .items_center()
                                                    .font_family(mono_font.clone())
                                                    .text_size(px(11.5))
                                                    .font_weight(if is_primary_port {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_primary_port {
                                                        t.text_primary
                                                    } else {
                                                        t.text_muted
                                                    })
                                                    .cursor_pointer()
                                                    .hover(move |s| {
                                                        s.bg(cell_hover_bg)
                                                            .text_color(t.text_primary)
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.runtime
                                                            .clipboard
                                                            .mark_self_copied(&copy_addr);
                                                        let _ = this
                                                            .runtime
                                                            .platform
                                                            .copy_text(&copy_addr);
                                                        this.toast_success(format!(
                                                            "已复制 :{port_num}"
                                                        ));
                                                        cx.notify();
                                                    }))
                                                    .child(chip_label)
                                            },
                                        ),
                                    )
                                    .when(extra_hidden > 0, |wrap| {
                                        let more_txt: SharedString =
                                            format!("+{extra_hidden}").into();
                                        wrap.child(
                                            div()
                                                .h(px(23.0))
                                                .px(px(6.0))
                                                .flex()
                                                .items_center()
                                                .font_family(mono_font.clone())
                                                .text_size(px(11.0))
                                                .text_color(t.text_muted)
                                                .child(more_txt),
                                        )
                                    }),
                            ),
                    )
                })
                // 4. 工作目录（完整换行展示，支持一键打开或点击复制）
                .when_some(raw_cwd, |col, cwd_full| {
                    let display_cwd: SharedString = shorten_home_text(&cwd_full).into();
                    let cwd_to_open = cwd_full.clone();
                    let cwd_to_copy = cwd_full;

                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .child("工作目录"),
                                    )
                                    .child(
                                        div()
                                            .id("proc-detail-open-cwd")
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.5))
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(cell_hover_bg).text_color(t.text_primary)
                                            })
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                let _ = this
                                                    .runtime
                                                    .platform
                                                    .open_external(&cwd_to_open);
                                                this.hide_window(false, window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/folder.svg")
                                                    .size(px(11.0))
                                                    .text_color(t.text_muted),
                                            )
                                            .child("打开"),
                                    ),
                            )
                            .child(
                                div()
                                    .id("proc-detail-copy-cwd")
                                    .w_full()
                                    .px(px(9.5))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .bg(t.elevated_bg)
                                    .border_1()
                                    .border_color(t.hairline)
                                    .font_family(mono_font.clone())
                                    .text_size(px(11.0))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .hover(move |s| s.border_color(t.keycap_border))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.runtime.clipboard.mark_self_copied(&cwd_to_copy);
                                        let _ = this.runtime.platform.copy_text(&cwd_to_copy);
                                        this.toast_success("已复制目录路径");
                                        cx.notify();
                                    }))
                                    .child(display_cwd),
                            ),
                    )
                })
                // 5. 启动命令（核对完整参数防误杀，点击可复制）
                .when_some(raw_cmd, |col, cmd_full| {
                    let display_cmd: SharedString =
                        truncate_chars(&shorten_home_text(&cmd_full), 260).into();
                    let cmd_to_copy = cmd_full;

                    col.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .child("启动命令"),
                                    )
                                    .child(
                                        div()
                                            .id("proc-detail-copy-cmd")
                                            .px(px(5.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .gap(px(3.5))
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(cell_hover_bg).text_color(t.text_primary)
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.runtime
                                                    .clipboard
                                                    .mark_self_copied(&cmd_to_copy);
                                                let _ =
                                                    this.runtime.platform.copy_text(&cmd_to_copy);
                                                this.toast_success("已复制启动命令");
                                                cx.notify();
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/copy.svg")
                                                    .size(px(10.5))
                                                    .text_color(t.text_muted),
                                            )
                                            .child("复制"),
                                    ),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px(px(9.5))
                                    .py(px(7.0))
                                    .rounded(px(7.0))
                                    .bg(t.elevated_bg)
                                    .border_1()
                                    .border_color(t.hairline)
                                    .font_family(mono_font)
                                    .text_size(px(10.5))
                                    .text_color(t.text_muted)
                                    .child(display_cmd),
                            ),
                    )
                })
                .into_any_element()
        } else {
            div().flex_1().into_any_element()
        };

        div()
            .flex_1()
            .min_h(px(0.0))
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(left_list)
                    .child(right_inspector),
            )
            .into_any_element()
    }
}
