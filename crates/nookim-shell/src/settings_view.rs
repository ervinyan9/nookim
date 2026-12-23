use gpui::{
    AnyElement, Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, svg,
};
use mod_model_hub::{AssetStatus, ModelAssetId, ModelMirror};
use mod_ssh::available_terminal_options;
use mod_window_mgr::WindowSnapAction;
use nookim_kernel::{
    ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_SCREENSHOT_CAPTURE, ModuleState,
};
use nookim_platform::{KeymapRuntimeState, is_kanata_running};

use crate::assets::resolve_icon_path;
use crate::theme::ThemeMode;
use crate::window::{NookimWindow, SettingsTab};

impl NookimWindow {
    /// 统一设置中心（MasterDetail 重设计版）：
    /// - 左侧 156px 克制导航栏；
    /// - 右侧独立可滚动内容区：清晰页面抬头 + 分组内嵌卡片 + 1px 行间发丝分隔 + 实体胶囊开关与分段控件。
    pub(crate) fn render_settings_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let nav = div()
            .w(px(156.0))
            .h_full()
            .px(px(10.0))
            .py(px(10.0))
            .border_r_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .gap(px(3.0))
            .children(
                SettingsTab::visible_tabs()
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(idx, tab)| {
                        let is_sel = tab == self.settings_tab;
                        div()
                            .id(("set-nav", idx))
                            .h(px(34.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(if is_sel {
                                t.selected_bg
                            } else {
                                gpui::rgba(0x00000000)
                            })
                            .flex()
                            .items_center()
                            .gap(px(9.0))
                            .text_xs()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.settings_tab != tab {
                                    this.settings_tab = tab;
                                    this.stage_epoch = this.stage_epoch.wrapping_add(1);
                                    this.recording_action_id = None;
                                    this.empty_subview_return_presses = 0;
                                    cx.notify();
                                }
                            }))
                            .child(
                                svg()
                                    .path(tab.icon_path())
                                    .size(px(15.0))
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    }),
                            )
                            .child(
                                div()
                                    .text_color(if is_sel {
                                        t.text_primary
                                    } else {
                                        t.text_muted
                                    })
                                    .child(tab.label()),
                            )
                    }),
            );

        let detail = match self.settings_tab {
            SettingsTab::General => self.render_settings_general(cx),
            SettingsTab::Hotkeys => self.render_settings_hotkeys(cx),
            SettingsTab::MacKeymap => self.render_settings_mac_keymap(cx),
            SettingsTab::Clipboard => self.render_settings_clipboard(cx),
            SettingsTab::LocalAi => self.render_settings_local_ai(cx),
            SettingsTab::Catalog => self.render_settings_catalog(cx),
            SettingsTab::Sync => self.render_settings_sync(cx),
            SettingsTab::Modules => self.render_settings_modules_and_diag(cx),
        };

        div()
            .flex_1()
            .flex()
            .min_h(px(0.0))
            .child(nav)
            .child(
                div()
                    .id("settings-detail-scroll")
                    .flex_1()
                    .h_full()
                    .px(px(18.0))
                    .py(px(14.0))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(detail),
            )
            .into_any_element()
    }

    fn render_page_header(&self, title: &'static str, subtitle: &'static str) -> AnyElement {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(3.0))
            .child(div().text_size(px(14.0)).text_color(t.text_primary).child(title))
            .child(div().text_size(px(11.5)).text_color(t.text_muted).child(subtitle))
            .into_any_element()
    }

    fn render_group_label(&self, text: &'static str) -> AnyElement {
        div()
            .text_size(px(11.0))
            .text_color(self.theme.text_muted)
            .px(px(2.0))
            .child(text)
            .into_any_element()
    }

    fn render_grouped_card(&self, rows: Vec<AnyElement>) -> AnyElement {
        let t = self.theme;
        let len = rows.len();
        let mut card = div()
            .rounded(px(9.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .overflow_hidden();

        for (idx, row) in rows.into_iter().enumerate() {
            card = card.child(row);
            if idx + 1 < len {
                card = card.child(div().mx(px(14.0)).h(px(1.0)).bg(t.hairline));
            }
        }
        card.into_any_element()
    }

    fn render_setting_row(
        &self,
        title: impl Into<SharedString>,
        desc: impl Into<SharedString>,
        control: AnyElement,
    ) -> AnyElement {
        let t = self.theme;
        let desc_str: SharedString = desc.into();
        div()
            .px(px(14.0))
            .py(px(10.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(14.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_primary)
                            .child(title.into()),
                    )
                    .when(!desc_str.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.text_muted)
                                .child(desc_str),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
            .into_any_element()
    }

    /// 实体胶囊切换开关（34×18px 轨道 + 14×14px 实体圆钮，严格对齐 prototype.html Token）。
    fn render_toggle_switch(
        &self,
        id: impl Into<gpui::ElementId>,
        checked: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        div()
            .id(id.into())
            .w(px(34.0))
            .h(px(18.0))
            .px(px(2.0))
            .rounded(px(99.0))
            .bg(if checked {
                t.switch_on_bg
            } else {
                t.switch_off_bg
            })
            .flex()
            .items_center()
            .when(checked, |el| el.justify_end())
            .when(!checked, |el| el.justify_start())
            .cursor_pointer()
            .on_click(cx.listener(on_click))
            .child(
                div()
                    .w(px(14.0))
                    .h(px(14.0))
                    .rounded(px(99.0))
                    .bg(t.switch_knob),
            )
            .into_any_element()
    }

    fn render_pill_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        danger: bool,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        div()
            .id(id.into())
            .px(px(10.0))
            .py(px(4.5))
            .rounded(px(6.0))
            .bg(t.keycap_bg)
            .border_1()
            .border_color(t.keycap_border)
            .text_size(px(11.5))
            .text_color(if danger { t.signal_err } else { t.text_primary })
            .cursor_pointer()
            .on_click(cx.listener(on_click))
            .child(label.into())
            .into_any_element()
    }

    fn render_settings_general(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_dark = t.mode == ThemeMode::SmokedTitanium;
        let app_count = self.runtime.launcher.app_count();

        let theme_segmented = div()
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(t.window_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .id("seg-theme-dark")
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if is_dark {
                        t.keycap_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_size(px(11.5))
                    .text_color(if is_dark { t.text_primary } else { t.text_muted })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.theme.mode != ThemeMode::SmokedTitanium {
                            this.toggle_theme(cx);
                        }
                    }))
                    .child("烟熏钛灰"),
            )
            .child(
                div()
                    .id("seg-theme-light")
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if !is_dark {
                        t.keycap_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_size(px(11.5))
                    .text_color(if !is_dark { t.text_primary } else { t.text_muted })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.theme.mode != ThemeMode::AnodizedSilver {
                            this.toggle_theme(cx);
                        }
                    }))
                    .child("阳极亮银"),
            )
            .into_any_element();

        let blur_switch = self.render_toggle_switch(
            "sw-blur",
            self.blur_to_hide,
            |this, _, _, cx| this.toggle_blur_to_hide(cx),
            cx,
        );
        let auto_switch = self.render_toggle_switch(
            "sw-autostart",
            self.autostart_enabled,
            |this, _, _, cx| this.toggle_autostart(cx),
            cx,
        );
        let rescan_btn = self.render_pill_button(
            "btn-rescan-apps",
            "重新扫描",
            false,
            |this, _, _, cx| this.rescan_apps(cx),
            cx,
        );

        let gap_px = self
            .runtime
            .config
            .lock()
            .map(|c| c.shared.window_gap_px)
            .unwrap_or(0);
        let gap_segmented = div()
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(t.window_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(
                div()
                    .id("seg-gap-0")
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if gap_px == 0 {
                        t.keycap_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_xs()
                    .text_color(if gap_px == 0 {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_window_gap_px(0, cx);
                    }))
                    .child("0px 紧贴"),
            )
            .child(
                div()
                    .id("seg-gap-6")
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if gap_px != 0 {
                        t.keycap_bg
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_xs()
                    .text_color(if gap_px != 0 {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.set_window_gap_px(6, cx);
                    }))
                    .child("6px 留缝"),
            )
            .into_any_element();

        let is_macos = cfg!(target_os = "macos");
        let ssh_opts = available_terminal_options(is_macos);
        let current_ssh_term = self
            .runtime
            .config
            .lock()
            .ok()
            .and_then(|c| c.platform.ssh_terminal_app.clone())
            .unwrap_or_else(|| {
                ssh_opts
                    .first()
                    .map(|(id, _)| (*id).to_string())
                    .unwrap_or_default()
            });
        let ssh_term_row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(4.0))
            .children(ssh_opts.iter().enumerate().map(|(i, &(opt_id, label))| {
                let active = current_ssh_term.eq_ignore_ascii_case(opt_id);
                let opt_owned = opt_id.to_string();
                div()
                    .id(("ssh-term-opt", i))
                    .px(px(8.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if active {
                        t.selected_bg
                    } else {
                        t.keycap_bg
                    })
                    .border_1()
                    .border_color(if active {
                        t.selected_border
                    } else {
                        t.keycap_border
                    })
                    .text_size(px(11.0))
                    .text_color(if active {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_ssh_terminal_app(Some(opt_owned.clone()), cx);
                    }))
                    .child(label)
            }))
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("通用", "外观材质、浮窗行为与本机应用索引"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row("外观主题", "双端共享偏好，实时生效", theme_segmented),
                self.render_setting_row(
                    "失焦自动收起",
                    "点击外部窗口时平滑隐藏桌角",
                    blur_switch,
                ),
                self.render_setting_row(
                    "开机自动启动",
                    "以普通用户权限（asInvoker）常驻托盘",
                    auto_switch,
                ),
            ]))
            .child(self.render_group_label("窗口分屏与 SSH"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "分屏边距",
                    "外沿与相邻窗口中缝的对称像素留白",
                    gap_segmented,
                ),
                self.render_setting_row(
                    "SSH 首选终端",
                    "只读 ~/.ssh/config，从不读取私钥正文",
                    ssh_term_row,
                ),
            ]))
            .child(self.render_group_label("启动器索引"))
            .child(self.render_grouped_card(vec![self.render_setting_row(
                format!("已收录 {app_count} 个本机应用"),
                "已开启 OS 级实时目录监听，新装软件 1 秒内自动同步并提取彩色图标",
                rescan_btn,
            )]))
            .into_any_element()
    }

    fn render_settings_hotkeys(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_macos = cfg!(target_os = "macos");
        let hk_status = self.runtime.daemon.hotkey_status();
        let active_hk = hk_status.active_hotkey.unwrap_or_else(|| "未绑定".into());
        let conflict_note = hk_status.conflict_note;
        let recording_launcher = self.recording_action_id.as_deref() == Some(ACTION_LAUNCHER_TOGGLE);
        let recording_screenshot =
            self.recording_action_id.as_deref() == Some(ACTION_SCREENSHOT_CAPTURE);
        let recording_clip = self.recording_action_id.as_deref() == Some(ACTION_CLIPBOARD_OPEN);
        let shot_status = self.runtime.daemon.screenshot_hotkey_status();
        let active_shot_hk = shot_status
            .active_hotkey
            .unwrap_or_else(|| "未绑定".into());

        let configured_launcher = self
            .runtime
            .hotkeys
            .lock()
            .ok()
            .and_then(|r| {
                r.get(ACTION_LAUNCHER_TOGGLE)
                    .and_then(|e| e.binding.as_ref().map(|b| b.display(is_macos)))
            })
            .unwrap_or_else(|| "未绑定".into());

        let configured_screenshot = self
            .runtime
            .hotkeys
            .lock()
            .ok()
            .and_then(|r| {
                r.get(ACTION_SCREENSHOT_CAPTURE)
                    .and_then(|e| e.binding.as_ref().map(|b| b.display(is_macos)))
            })
            .unwrap_or_else(|| "未绑定".into());

        let configured_clip = self
            .runtime
            .hotkeys
            .lock()
            .ok()
            .and_then(|r| {
                r.get(ACTION_CLIPBOARD_OPEN)
                    .and_then(|e| e.binding.as_ref().map(|b| b.display(is_macos)))
            })
            .unwrap_or_else(|| "未绑定".into());

        let launcher_ctrl = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("btn-rec-launcher")
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded(px(6.0))
                    .bg(if recording_launcher {
                        t.selected_bg
                    } else {
                        t.keycap_bg
                    })
                    .border_1()
                    .border_color(if recording_launcher {
                        t.accent_metallic
                    } else {
                        t.keycap_border
                    })
                    .text_size(px(11.5))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_hotkey_recording(ACTION_LAUNCHER_TOGGLE, cx);
                    }))
                    .child(if recording_launcher {
                        "按下新组合键…".to_string()
                    } else {
                        active_hk.clone()
                    }),
            )
            .child(self.render_pill_button(
                "btn-hk-reset-l",
                "默认",
                false,
                |this, _, _, cx| this.reset_hotkey_default(ACTION_LAUNCHER_TOGGLE, cx),
                cx,
            ))
            .child(self.render_pill_button(
                "btn-hk-clear-l",
                "清除",
                false,
                |this, _, _, cx| this.clear_hotkey(ACTION_LAUNCHER_TOGGLE, cx),
                cx,
            ))
            .into_any_element();

        let screenshot_ctrl = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("btn-rec-screenshot")
                    .h(px(28.0))
                    .px(px(10.0))
                    .rounded(px(6.0))
                    .bg(if recording_screenshot {
                        t.accent_metallic
                    } else {
                        t.keycap_bg
                    })
                    .border_1()
                    .border_color(if recording_screenshot {
                        t.accent_metallic
                    } else {
                        t.keycap_border
                    })
                    .flex()
                    .items_center()
                    .text_size(px(11.5))
                    .text_color(if recording_screenshot {
                        t.window_bg
                    } else {
                        t.text_primary
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_hotkey_recording(ACTION_SCREENSHOT_CAPTURE, cx);
                    }))
                    .child(if recording_screenshot {
                        "按下新组合键…".to_string()
                    } else {
                        active_shot_hk.clone()
                    }),
            )
            .child(self.render_pill_button(
                "btn-hk-reset-s",
                "默认",
                false,
                |this, _, _, cx| this.reset_hotkey_default(ACTION_SCREENSHOT_CAPTURE, cx),
                cx,
            ))
            .child(self.render_pill_button(
                "btn-hk-clear-s",
                "清除",
                false,
                |this, _, _, cx| this.clear_hotkey(ACTION_SCREENSHOT_CAPTURE, cx),
                cx,
            ))
            .into_any_element();

        let clip_ctrl = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("btn-rec-clip")
                    .px(px(10.0))
                    .py(px(4.5))
                    .rounded(px(6.0))
                    .bg(if recording_clip {
                        t.selected_bg
                    } else {
                        t.keycap_bg
                    })
                    .border_1()
                    .border_color(if recording_clip {
                        t.accent_metallic
                    } else {
                        t.keycap_border
                    })
                    .text_size(px(11.5))
                    .text_color(t.text_primary)
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_hotkey_recording(ACTION_CLIPBOARD_OPEN, cx);
                    }))
                    .child(if recording_clip {
                        "按下新组合键…".to_string()
                    } else {
                        configured_clip
                    }),
            )
            .child(self.render_pill_button(
                "btn-hk-reset-c",
                "默认",
                false,
                |this, _, _, cx| this.reset_hotkey_default(ACTION_CLIPBOARD_OPEN, cx),
                cx,
            ))
            .into_any_element();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "快捷键",
                "点击键帽进入录制态；实时拦截内部、系统保留、外部占用及 Mac 键位层冲突",
            ))
            .when_some(conflict_note, |col, note| {
                col.child(
                    div()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .bg(t.selected_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .child(
                            svg()
                                .path("icons/alert-triangle.svg")
                                .size(px(15.0))
                                .flex_shrink_0()
                                .text_color(t.accent_metallic),
                        )
                        .child(div().text_color(t.text_primary).child(note)),
                )
            })
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "唤出 / 隐藏桌角",
                    format!("目标配置：{configured_launcher}（修改后立即热生效，无需重启）"),
                    launcher_ctrl,
                ),
                self.render_setting_row(
                    "框选截屏 / 桌面钉图",
                    format!(
                        "目标配置：{configured_screenshot}{}",
                        shot_status
                            .conflict_note
                            .as_ref()
                            .map(|n| format!(" · {n}"))
                            .unwrap_or_default()
                    ),
                    screenshot_ctrl,
                ),
                self.render_setting_row(
                    "打开剪贴板历史",
                    "唤出后直达剪贴板 MasterDetail 子视图（面板内亦可直接按此组合）",
                    clip_ctrl,
                ),
                self.render_setting_row(
                    "打开设置中心",
                    "主面板内随时呼出",
                    self.render_keycap(if is_macos { "⌘," } else { "Ctrl+," }, false)
                        .into_any_element(),
                ),
                self.render_setting_row(
                    "打开动作菜单",
                    "查看当前选中项的二级操作（VS Code、终端、格式化等）",
                    self.render_keycap(if is_macos { "⌘K" } else { "Ctrl+K" }, false)
                        .into_any_element(),
                ),
            ]))
            .child(self.render_group_label("窗口分屏（Rectangle 默认，点击可修改或解绑）"))
            .child(self.render_grouped_card(
                WindowSnapAction::ALL
                    .iter()
                    .copied()
                    .enumerate()
                    .map(|(idx, act)| {
                        let aid = act.action_id();
                        let recording = self.recording_action_id.as_deref() == Some(aid);
                        let (configured, conflict) = self
                            .runtime
                            .hotkeys
                            .lock()
                            .ok()
                            .and_then(|r| {
                                r.get(aid).map(|e| {
                                    let label = e
                                        .binding
                                        .as_ref()
                                        .map(|b| b.display(is_macos))
                                        .unwrap_or_else(|| "未绑定".into());
                                    let note = match &e.state {
                                        nookim_sdk::HotkeyRegistrationState::Conflict(c) => {
                                            Some(c.summary())
                                        }
                                        _ => None,
                                    };
                                    (label, note)
                                })
                            })
                            .unwrap_or_else(|| ("未绑定".into(), None));
                        let aid_rec = aid;
                        let aid_reset = aid;
                        let aid_clear = aid;
                        let ctrl = div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id(("btn-rec-win", idx))
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(6.0))
                                    .bg(if recording {
                                        t.selected_bg
                                    } else {
                                        t.keycap_bg
                                    })
                                    .border_1()
                                    .border_color(if recording {
                                        t.accent_metallic
                                    } else {
                                        t.keycap_border
                                    })
                                    .text_size(px(11.0))
                                    .text_color(t.text_primary)
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_hotkey_recording(aid_rec, cx);
                                    }))
                                    .child(if recording {
                                        "按下组合键…".to_string()
                                    } else {
                                        configured
                                    }),
                            )
                            .child(self.render_pill_button(
                                ("btn-win-reset", idx),
                                "默认",
                                false,
                                move |this, _, _, cx| this.reset_hotkey_default(aid_reset, cx),
                                cx,
                            ))
                            .child(self.render_pill_button(
                                ("btn-win-clear", idx),
                                "清除",
                                false,
                                move |this, _, _, cx| this.clear_hotkey(aid_clear, cx),
                                cx,
                            ))
                            .into_any_element();
                        self.render_setting_row(
                            act.title(),
                            conflict.unwrap_or_else(|| "全局静默分屏，不弹出主窗口".into()),
                            ctrl,
                        )
                    })
                    .collect(),
            ))
            .into_any_element()
    }

    fn render_settings_mac_keymap(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let state = self.runtime.keymap.state();
        let state_label = state.display_label();
        let is_running = matches!(
            state,
            KeymapRuntimeState::Active
                | KeymapRuntimeState::Paused
                | KeymapRuntimeState::SuspendedApp(_)
                | KeymapRuntimeState::SuspendedElevated
        );
        let is_paused = matches!(state, KeymapRuntimeState::Paused);
        let kanata_running = is_kanata_running();

        let excluded: Vec<String> = self
            .runtime
            .config
            .lock()
            .map(|c| c.platform.keymap_excluded_apps.clone())
            .unwrap_or_default();

        let enable_switch = self.render_toggle_switch(
            "sw-keymap-enable",
            is_running,
            |this, _, _, cx| this.toggle_keymap_enabled(cx),
            cx,
        );

        let mut rows = vec![self.render_setting_row(
            "启用 Mac Command 键位层",
            format!("当前运行态：{state_label} · 独立子进程隔离"),
            enable_switch,
        )];

        if is_running {
            let controls = div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(self.render_pill_button(
                    "btn-km-pause",
                    if is_paused { "恢复" } else { "暂停" },
                    false,
                    |this, _, _, cx| this.toggle_keymap_pause(cx),
                    cx,
                ))
                .child(self.render_pill_button(
                    "btn-km-estop",
                    "紧急停止",
                    true,
                    |this, _, _, cx| this.emergency_stop_keymap(cx),
                    cx,
                ))
                .into_any_element();
            rows.push(self.render_setting_row(
                "运行控制与物理逃生",
                "任何时候按 LCtrl + Space + Esc 立即释放合成键并退出 Worker",
                controls,
            ));
        }

        let rule_pairs = [
            ("LAlt + 字母 / 数字", "Ctrl + 对应键"),
            ("LAlt + Q", "Alt + F4（退出应用）"),
            ("LAlt + Tab", "系统切窗（松开确认）"),
            ("LAlt + Backspace", "删除至行首"),
            ("LAlt + ← / →", "Home / End"),
            ("LAlt + ↑ / ↓", "Ctrl+Home / End"),
            ("物理 LCtrl", "原样保留（终端 Ctrl+C）"),
        ];

        let rules_card = div()
            .p(px(12.0))
            .rounded(px(9.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .children(rule_pairs.into_iter().map(|(lhs, rhs)| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.5))
                    .child(div().text_color(t.text_primary).child(lhs))
                    .child(div().text_color(t.text_muted).child(rhs))
            }));

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "Mac 键位（仅 Windows）",
                "精确对齐本机 mac.kbd 语义，远程桌面与管理员窗口自动挂起防卡键",
            ))
            .when(kanata_running, |col| {
                col.child(
                    div()
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .bg(t.selected_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_xs()
                        .child(
                            svg()
                                .path("icons/alert-triangle.svg")
                                .size(px(15.0))
                                .text_color(t.accent_metallic),
                        )
                        .child(
                            div()
                                .text_color(t.text_primary)
                                .child("检测到外部 Kanata 正在运行：请先退出 Kanata 后再启用"),
                        ),
                )
            })
            .child(self.render_grouped_card(rows))
            .child(self.render_group_label("键位映射速查"))
            .child(rules_card)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("自动挂起排除名单"))
                    .child(self.render_pill_button(
                        "btn-add-ex-clip",
                        "+ 从剪贴板添加进程名",
                        false,
                        |this, _, _, cx| this.add_excluded_app_from_clipboard(cx),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(excluded.into_iter().enumerate().map(|(idx, app)| {
                        let app_del = app.clone();
                        div()
                            .id(("rm-ex", idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.elevated_bg)
                            .border_1()
                            .border_color(t.hairline)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_excluded_app(&app_del, cx);
                            }))
                            .child(div().text_color(t.text_primary).child(app))
                            .child(div().text_color(t.text_muted).child("×"))
                    })),
            )
            .into_any_element()
    }

    fn render_settings_clipboard(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (smart_enabled, excluded) = self
            .runtime
            .config
            .lock()
            .map(|c| {
                (
                    c.shared.clipboard_smart_suggest,
                    c.shared.clipboard_excluded_apps.clone(),
                )
            })
            .unwrap_or((true, Vec::new()));
        let count = self.runtime.clipboard.count();

        let suggest_switch = self.render_toggle_switch(
            "sw-clip-suggest",
            smart_enabled,
            |this, _, _, cx| this.toggle_clipboard_smart_suggest(cx),
            cx,
        );
        let clear_btn = self.render_pill_button(
            "btn-clip-clear-all",
            "清空未置顶",
            true,
            |this, _, _, cx| this.clear_unpinned_clipboard(cx),
            cx,
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "剪贴板与智能秒荐",
                "仅本地 SQLite 加密清理落盘，绝不上传云端；高熵密钥与密码管理器自动拦截",
            ))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "30 秒空态智能秒荐",
                    "刚复制 JSON、时间戳或链接后，唤出面板首行自动提供一键本地处理",
                    suggest_switch,
                ),
                self.render_setting_row(
                    format!("本地历史记录（共 {count} 条）"),
                    "保留最近 200 条未置顶文本；置顶记录永久保留",
                    clear_btn,
                ),
            ]))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("隐私来源排除名单（不记录、不预览）"))
                    .child(self.render_pill_button(
                        "btn-add-clip-ex",
                        "+ 从剪贴板添加进程名",
                        false,
                        |this, _, _, cx| this.add_clipboard_excluded_from_clipboard(cx),
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(excluded.into_iter().enumerate().map(|(idx, app)| {
                        let app_del = app.clone();
                        div()
                            .id(("rm-clip-ex", idx))
                            .px(px(9.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.elevated_bg)
                            .border_1()
                            .border_color(t.hairline)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.5))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_clipboard_excluded(&app_del, cx);
                            }))
                            .child(div().text_color(t.text_primary).child(app))
                            .child(div().text_color(t.text_muted).child("×"))
                    })),
            )
            .into_any_element()
    }

    fn render_settings_catalog(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (workspaces, quicklinks) = self
            .runtime
            .config
            .lock()
            .map(|cfg| {
                let ws: Vec<(String, String, String)> = cfg
                    .shared
                    .workspaces
                    .iter()
                    .map(|w| {
                        let p = cfg
                            .device
                            .workspace_paths
                            .get(&w.id)
                            .cloned()
                            .unwrap_or_else(|| "待重绑本机路径".into());
                        (w.id.clone(), w.label.clone(), p)
                    })
                    .collect();
                let ql: Vec<(String, String, String, String)> = cfg
                    .shared
                    .quicklinks
                    .iter()
                    .map(|q| {
                        (
                            q.id.clone(),
                            q.title.clone(),
                            q.keyword.clone().unwrap_or_default(),
                            q.url_template.clone(),
                        )
                    })
                    .collect();
                (ws, ql)
            })
            .unwrap_or_default();

        let ws_rows: Vec<AnyElement> = if workspaces.is_empty() {
            vec![self.render_setting_row(
                "暂无常用目录",
                "复制任意本机目录路径后点击右上角添加，即可快速搜索并用 VS Code / 终端打开",
                div().into_any_element(),
            )]
        } else {
            workspaces
                .into_iter()
                .enumerate()
                .map(|(idx, (id, label, path))| {
                    let rm = self.render_pill_button(
                        ("rm-ws", idx),
                        "移除",
                        false,
                        move |this, _, _, cx| this.remove_workspace(&id, cx),
                        cx,
                    );
                    self.render_setting_row(label, path, rm)
                })
                .collect()
        };

        let ql_rows: Vec<AnyElement> = quicklinks
            .into_iter()
            .enumerate()
            .map(|(idx, (id, title, kw, url))| {
                let ctrl = div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(!kw.is_empty(), |el| el.child(self.render_keycap(kw, false)))
                    .child(self.render_pill_button(
                        ("rm-ql", idx),
                        "移除",
                        false,
                        move |this, _, _, cx| this.remove_quicklink(&id, cx),
                        cx,
                    ))
                    .into_any_element();
                self.render_setting_row(title, url, ctrl)
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "常用目录与快捷网址",
                "逻辑名称跨端共享，真实路径按设备独立解析（Device 层）",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("常用目录工作区"))
                    .child(self.render_pill_button(
                        "btn-add-ws-clip",
                        "+ 从剪贴板添加目录",
                        false,
                        |this, _, _, cx| this.add_workspace_from_clipboard(cx),
                        cx,
                    )),
            )
            .child(self.render_grouped_card(ws_rows))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("快捷网址（支持 {query} 搜索词）"))
                    .child(self.render_pill_button(
                        "btn-add-ql-clip",
                        "+ 从剪贴板添加网址",
                        false,
                        |this, _, _, cx| this.add_quicklink_from_clipboard(cx),
                        cx,
                    )),
            )
            .child(self.render_grouped_card(ql_rows))
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.text_muted)
                    .child("使用示例：输入 `gh gpui` 直接在 GitHub 搜索，选中目录按 Ctrl+K 选择 VS Code 或终端打开。"),
            )
            .into_any_element()
    }

    fn render_settings_local_ai(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (mirror, custom_url) = self.runtime.model_hub.current_mirror();
        let idle_secs = self
            .runtime
            .config
            .lock()
            .map(|c| c.shared.ai_idle_unload_secs)
            .unwrap_or(180);
        let cur_tier = self.runtime.ocr_translate.translate_tier();
        let llama_ok = self.runtime.model_hub.find_llama_server().is_some();
        let ort_ok = self.runtime.model_hub.find_onnxruntime_dylib().is_some();

        let mirror_seg = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                [
                    ModelMirror::ModelScope,
                    ModelMirror::HuggingFace,
                    ModelMirror::Custom,
                ]
                .into_iter()
                .enumerate()
                .map(|(i, m)| {
                    let active = mirror == m;
                    div()
                        .id(("ai-mirror", i))
                        .px(px(8.0))
                        .py(px(3.5))
                        .rounded(px(5.0))
                        .bg(if active {
                            t.selected_bg
                        } else {
                            t.keycap_bg
                        })
                        .border_1()
                        .border_color(if active {
                            t.selected_border
                        } else {
                            t.keycap_border
                        })
                        .text_size(px(11.0))
                        .text_color(if active {
                            t.text_primary
                        } else {
                            t.text_muted
                        })
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_ai_model_mirror(m, cx);
                        }))
                        .child(match m {
                            ModelMirror::ModelScope => "ModelScope",
                            ModelMirror::HuggingFace => "HuggingFace",
                            ModelMirror::Custom => "自定义",
                        })
                }),
            )
            .into_any_element();

        let idle_seg = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children([120u64, 180, 300].into_iter().enumerate().map(|(i, s)| {
                let active = idle_secs == s;
                div()
                    .id(("ai-idle", i))
                    .px(px(8.0))
                    .py(px(3.5))
                    .rounded(px(5.0))
                    .bg(if active {
                        t.selected_bg
                    } else {
                        t.keycap_bg
                    })
                    .border_1()
                    .border_color(if active {
                        t.selected_border
                    } else {
                        t.keycap_border
                    })
                    .text_size(px(11.0))
                    .text_color(if active {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_ai_idle_unload_secs(s, cx);
                    }))
                    .child(format!("{} 分钟", s / 60))
            }))
            .into_any_element();

        let tier_seg = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .children(
                [ModelAssetId::HyMt3Q4Km, ModelAssetId::HyMt2Light2Bit]
                    .into_iter()
                    .enumerate()
                    .map(|(i, tier)| {
                        let active = cur_tier == tier;
                        div()
                            .id(("ai-tier", i))
                            .px(px(8.0))
                            .py(px(3.5))
                            .rounded(px(5.0))
                            .bg(if active {
                                t.selected_bg
                            } else {
                                t.keycap_bg
                            })
                            .border_1()
                            .border_color(if active {
                                t.selected_border
                            } else {
                                t.keycap_border
                            })
                            .text_size(px(11.0))
                            .text_color(if active {
                                t.text_primary
                            } else {
                                t.text_muted
                            })
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_ai_translate_tier(tier, cx);
                            }))
                            .child(match tier {
                                ModelAssetId::HyMt2Light2Bit => "Hy-MT2 轻量",
                                _ => "Hy-MT3 推荐",
                            })
                    }),
            )
            .into_any_element();

        let asset_rows: Vec<AnyElement> = [
            ModelAssetId::PpOcrV5Mobile,
            ModelAssetId::HyMt3Q4Km,
            ModelAssetId::HyMt2Light2Bit,
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, id)| {
            let status = self.runtime.model_hub.asset_status(id);
            let (desc, btn_label, is_dl, can_del) = match &status {
                AssetStatus::NotDownloaded => (
                    format!("未下载 · 约 {} · 首次使用时自动后台下载", id.size_label()),
                    "立即下载",
                    false,
                    false,
                ),
                AssetStatus::Downloading(p) => (
                    format!(
                        "下载中 {:.0}% · {:.1} MB/s · {}",
                        p.fraction() * 100.0,
                        p.speed_bps as f64 / (1024.0 * 1024.0),
                        p.source_label
                    ),
                    "取消",
                    true,
                    false,
                ),
                AssetStatus::Verifying => ("正在校验 SHA256…".into(), "取消", true, false),
                AssetStatus::Ready => (
                    format!("已就绪（{}）· 校验通过", id.size_label()),
                    "已就绪",
                    false,
                    true,
                ),
                AssetStatus::Failed(e) => (format!("失败：{e}"), "重试", false, false),
            };
            let mut ctrl = div().flex().items_center().gap(px(5.0));
            if !matches!(status, AssetStatus::Ready) {
                ctrl = ctrl.child(self.render_pill_button(
                    ("ai-dl", idx),
                    btn_label,
                    false,
                    move |this, _, _, cx| {
                        if is_dl {
                            this.runtime.model_hub.cancel_download(id);
                        } else {
                            this.runtime.model_hub.start_download_async(id);
                        }
                        cx.notify();
                    },
                    cx,
                ));
            }
            if can_del {
                ctrl = ctrl.child(self.render_pill_button(
                    ("ai-del", idx),
                    "删除缓存",
                    true,
                    move |this, _, _, cx| {
                        let _ = this.runtime.model_hub.delete_asset(id);
                        this.status_hint = Some(format!("已清理 {} 缓存", id.display_name()));
                        cx.notify();
                    },
                    cx,
                ));
            }
            self.render_setting_row(id.display_name(), desc, ctrl.into_any_element())
        })
        .collect();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "本地 AI",
                "模型绝不打进安装包；首次使用自动从镜像源断点续传并校验 SHA256，全本地离线推理",
            ))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "模型下载源",
                    custom_url
                        .map(|u| format!("当前自定义：{u}"))
                        .unwrap_or_else(|| format!("当前：{}", mirror.label())),
                    mirror_seg,
                ),
                self.render_setting_row(
                    "翻译模型档位",
                    "Hy-MT3 质量更优（1.29 GB）；轻量档适合小内存设备",
                    tier_seg,
                ),
                self.render_setting_row(
                    "空闲自动回收",
                    "无翻译请求后自动退出 llama-server 释放内存/显存",
                    idle_seg,
                ),
            ]))
            .child(self.render_group_label("外置模型与运行时状态"))
            .child(self.render_grouped_card(asset_rows))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "ONNXRuntime 动态库",
                    if ort_ok {
                        "已检测到本机 libonnxruntime / onnxruntime.dll"
                    } else {
                        "未检测到（可配置 ORT_DYLIB_PATH 或放入数据目录 runtime/）"
                    },
                    div().into_any_element(),
                ),
                self.render_setting_row(
                    "llama-server 推理引擎",
                    if llama_ok {
                        "已检测到本机 llama-server"
                    } else {
                        "未检测到（请安装 llama.cpp 或放入数据目录 runtime/）"
                    },
                    div().into_any_element(),
                ),
            ]))
            .into_any_element()
    }

    fn render_settings_sync(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (device_name, bundle_path_str, unresolved, ws_count, ql_count) = self
            .runtime
            .config
            .lock()
            .ok()
            .map(|cfg| {
                (
                    cfg.device.device_name.clone(),
                    cfg.default_bundle_path().to_string_lossy().to_string(),
                    cfg.unresolved_workspace_infos(),
                    cfg.shared.workspaces.len(),
                    cfg.shared.quicklinks.len(),
                )
            })
            .unwrap_or_else(|| ("本机".into(), "nookim-config-bundle.json".into(), Vec::new(), 0, 0));

        let export_btn = self.render_pill_button(
            "btn-export-bundle",
            "导出到桌面",
            true,
            |this, _, _, cx| this.export_config_bundle(cx),
            cx,
        );
        let import_btn = self.render_pill_button(
            "btn-import-bundle",
            "从桌面导入",
            false,
            |this, _, _, cx| this.import_config_bundle(cx),
            cx,
        );

        let chain_meta = self.runtime.config_sync.current_chain_meta();
        let snapshots = self.runtime.config_sync.list_snapshots();
        let device_name_for_chain = device_name.clone();
        let chain_card = if let Some(meta) = chain_meta {
            let chain_short: String = meta.chain_id.chars().take(12).collect();
            self.render_grouped_card(vec![
                self.render_setting_row(
                    format!("Sync Chain 已启用 · Epoch {}", meta.epoch),
                    format!("群 ID：{chain_short}… · {} 台成员设备 · 密钥存 Keychain/DPAPI", meta.members.len()),
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(self.render_pill_button(
                            "btn-chain-copy-phrase",
                            "复制入群短语",
                            false,
                            |this, _, _, cx| match this.runtime.config_sync.export_join_phrase() {
                                Ok(phrase) => {
                                    this.runtime.clipboard.mark_self_copied(&phrase);
                                    let _ = this.runtime.platform.copy_text(&phrase);
                                    this.status_hint = Some("已复制加密入群短语（请私下粘贴给新设备）".into());
                                    cx.notify();
                                }
                                Err(e) => {
                                    this.status_hint = Some(e);
                                    cx.notify();
                                }
                            },
                            cx,
                        ))
                        .child(self.render_pill_button(
                            "btn-chain-leave",
                            "退出同步群",
                            true,
                            |this, _, _, cx| {
                                let _ = this.runtime.config_sync.leave_chain();
                                this.status_hint = Some("已退出 Sync Chain 并清除本机群密钥".into());
                                cx.notify();
                            },
                            cx,
                        ))
                        .into_any_element(),
                ),
                self.render_setting_row(
                    format!("本地配置快照（{}/5）", snapshots.len()),
                    snapshots
                        .first()
                        .map(|s| format!("最新快照：{}", s.reason))
                        .unwrap_or_else(|| "每次合并前自动备份，可一键回退".into()),
                    self.render_pill_button(
                        "btn-sync-rollback",
                        "回退上一版本",
                        false,
                        |this, _, _, cx| {
                            match this.runtime.config_sync.rollback_latest() {
                                Ok(info) => {
                                    if let Ok(reloaded) = nookim_kernel::ConfigService::load_or_create(
                                        &this.runtime.config_dir,
                                        this.runtime.platform.os_name(),
                                    ) && let Ok(mut cfg) = this.runtime.config.lock()
                                    {
                                        *cfg = reloaded;
                                    }
                                    this.status_hint =
                                        Some(format!("已回退至快照：{}", info.reason));
                                }
                                Err(e) => this.status_hint = Some(e),
                            }
                            cx.notify();
                        },
                        cx,
                    ),
                ),
            ])
        } else {
            self.render_grouped_card(vec![self.render_setting_row(
                "尚未创建多设备同步群",
                "无账号模式：在本机生成加密群密钥后，通过短语加入第 2..N 台设备",
                self.render_pill_button(
                    "btn-chain-create",
                    "创建同步群",
                    false,
                    move |this, _, _, cx| {
                        match this
                            .runtime
                            .config_sync
                            .create_new_chain(&device_name_for_chain)
                        {
                            Ok(_) => this.status_hint = Some("已创建加密 Sync Chain".into()),
                            Err(e) => this.status_hint = Some(e),
                        }
                        cx.notify();
                    },
                    cx,
                ),
            )])
        };

        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "设备与同步",
                "无账号 Sync Chain 自动同步与跨端配置包：仅同步 Shared 与可选同 OS Platform，严禁泄漏本机路径与密钥",
            ))
            .child(self.render_group_label("无账号加密设备群（Sync Chain）"))
            .child(chain_card)
            .child(self.render_group_label("跨端配置包（Windows ↔ macOS）"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "本机标识",
                    format!(
                        "{device_name} · {}（已配置 {ws_count} 个工作区 / {ql_count} 个快捷网址）",
                        self.runtime.platform.os_name()
                    ),
                    div().into_any_element(),
                ),
                self.render_setting_row(
                    "导出个人配置包",
                    format!("输出至 {bundle_path_str}（仅含共享偏好与平台热键）"),
                    export_btn,
                ),
                self.render_setting_row(
                    "导入配置包",
                    "读取桌面 nookim-config-bundle.json；异构 OS 自动保留本机平台热键",
                    import_btn,
                ),
            ]));

        if !unresolved.is_empty() {
            let rebind_rows: Vec<AnyElement> = unresolved
                .into_iter()
                .enumerate()
                .map(|(idx, info)| {
                    let ws_id = info.id.clone();
                    let title = match &info.alias {
                        Some(alias) => format!("{}（别名 {alias}）", info.label),
                        None => info.label.clone(),
                    };
                    let mut actions = div().flex().items_center().gap(px(6.0));
                    if let Some(first_cand) = info.candidate_paths.first() {
                        let cand_str = first_cand.to_string_lossy().to_string();
                        let ws_id_btn = ws_id.clone();
                        let cand_btn = cand_str.clone();
                        actions = actions.child(self.render_pill_button(
                            ("btn-rebind-auto", idx),
                            "一键绑定候选",
                            true,
                            move |this, _, _, cx| {
                                this.rebind_workspace_local_path(
                                    ws_id_btn.clone(),
                                    cand_btn.clone(),
                                    cx,
                                );
                            },
                            cx,
                        ));
                    } else {
                        actions = actions.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(t.text_muted)
                                .child("请在「目录与网址」粘贴本地路径"),
                        );
                    }
                    let subtitle = if let Some(first_cand) = info.candidate_paths.first() {
                        format!("检测到本机候选目录：{}", first_cand.display())
                    } else {
                        format!("逻辑工作区 {} 尚未绑定本机有效路径", info.id)
                    };
                    self.render_setting_row(title, subtitle, actions.into_any_element())
                })
                .collect();

            col = col
                .child(self.render_group_label("待重绑的跨端逻辑工作区"))
                .child(self.render_grouped_card(rebind_rows));
        }

        col.into_any_element()
    }

    fn render_settings_modules_and_diag(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let cfg_dir_str = self.runtime.config_dir.to_string_lossy().to_string();
        let os_label = if cfg!(target_os = "windows") {
            "Windows (asInvoker 普通用户权限)"
        } else {
            "macOS"
        };

        let mod_rows: Vec<AnyElement> = self
            .modules
            .iter()
            .enumerate()
            .map(|(idx, snap)| {
                let id = snap.manifest.id;
                let locked = snap.manifest.core_locked;
                let active = snap.state == ModuleState::Active;
                let icon_path = resolve_icon_path(snap.manifest.icon);
                let subtitle = match &snap.state {
                    ModuleState::Active if locked => "核心底座（不可关闭）".to_string(),
                    ModuleState::Active => "运行中".to_string(),
                    ModuleState::Disabled => "已关闭（热键已自动挂起）".to_string(),
                    ModuleState::UnsupportedOs => "非当前系统模块".to_string(),
                    ModuleState::Faulted(e) => format!("故障舱壁隔离：{e}"),
                };

                let control = if locked {
                    div()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(5.0))
                        .bg(t.keycap_bg)
                        .text_size(px(11.0))
                        .text_color(t.text_muted)
                        .child("核心锁定")
                        .into_any_element()
                } else {
                    self.render_toggle_switch(
                        ("sw-mod", idx),
                        active,
                        move |this, _, window, cx| this.toggle_module(id, window, cx),
                        cx,
                    )
                };

                div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                svg()
                                    .path(icon_path)
                                    .size(px(16.0))
                                    .text_color(t.accent_metallic),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .text_color(t.text_primary)
                                            .child(snap.manifest.name),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.text_muted)
                                            .child(subtitle),
                                    ),
                            ),
                    )
                    .child(control)
                    .into_any_element()
            })
            .collect();

        let open_cfg_path = cfg_dir_str.clone();
        let open_cfg_btn = self.render_pill_button(
            "btn-open-cfg-dir",
            "打开目录",
            false,
            move |this, _, window, cx| {
                this.execute_module_action(
                    "builtin.quick_run",
                    "open_url",
                    nookim_sdk::Payload::Text(open_cfg_path.clone()),
                    window,
                    cx,
                );
            },
            cx,
        );

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header(
                "模块与诊断",
                "正交内生模块热启停、故障舱壁隔离与四层本地配置位置",
            ))
            .child(self.render_group_label("内生模块"))
            .child(self.render_grouped_card(mod_rows))
            .child(self.render_group_label("系统诊断"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "运行环境",
                    os_label,
                    div().into_any_element(),
                ),
                self.render_setting_row("四层配置目录", cfg_dir_str, open_cfg_btn),
            ]))
            .into_any_element()
    }
}
