use gpui::{
    AnimationExt, AnyElement, Context, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px, relative,
    rgba, svg,
};
use mod_lexicon::{
    GeminiKeySource, LexiconProvider, effective_provider_catalog,
    effective_provider_default_model, effective_provider_enabled_models,
};
use mod_model_hub::{AssetStatus, ModelAssetId, ModelMirror};
use mod_ssh::available_terminal_options;
use mod_window_mgr::WindowSnapAction;
use nookim_kernel::{
    ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_SCREENSHOT_CAPTURE, ModuleState,
};
#[cfg(target_os = "windows")]
use nookim_platform::{KeymapRuntimeState, is_kanata_running};
use nookim_sdk::{PermissionKind, PermissionState};

use crate::assets::resolve_icon_path;
use crate::motion::NookimMotion;
use crate::theme::{AppearanceMode, ThemeEntry};
use crate::window::{
    LexiconDirectField, LexiconSubTab, NookimWindow, SettingsDraftKind, SettingsInlineDraft,
    SettingsTab, clamp_char_boundary,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ButtonTone {
    Primary,
    Secondary,
    Danger,
}

const PASSWORD_MANAGER_PRESETS: &[&str] = &["1Password", "KeePassXC", "Bitwarden"];

const DYNAMIC_SETTINGS_TABS: &[SettingsTab] = &[
    SettingsTab::WindowSnap,
    SettingsTab::Clipboard,
    SettingsTab::Ssh,
    SettingsTab::Lexicon,
    SettingsTab::OcrTranslate,
];

struct SearchEntry {
    tab: SettingsTab,
    required_module: Option<&'static str>,
    title: &'static str,
    subtitle: &'static str,
    keywords: &'static str,
    open_config_dir: bool,
}

const SETTINGS_SEARCH_INDEX: &[SearchEntry] = &[
    SearchEntry {
        tab: SettingsTab::General,
        required_module: None,
        title: "外观与主题",
        subtitle: "跟随系统、深色 / 浅色与 ~/.nookim 自定义主题",
        keywords: "theme dark light system icon 主题 深色 浅色 跟随系统 外观 图标 烟熏 钛灰 亮银 曜石 暖纸",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::General,
        required_module: None,
        title: "失焦自动收起",
        subtitle: "点击外部窗口时隐藏桌角",
        keywords: "blur hide 失焦 隐藏 自动收起",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::General,
        required_module: None,
        title: "开机自动启动",
        subtitle: "登录后常驻系统托盘",
        keywords: "autostart startup boot 开机 自启 启动",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::General,
        required_module: None,
        title: "本机应用索引",
        subtitle: "查看数量并重新扫描",
        keywords: "app index rescan 应用 扫描 索引",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Hotkeys,
        required_module: None,
        title: "全局快捷键",
        subtitle: "唤出桌角、截屏钉图与剪贴板热键",
        keywords: "hotkey shortcut 快捷键 热键 截屏 唤出 剪贴板",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Hotkeys,
        required_module: None,
        title: "Mac Command 键位",
        subtitle: "Windows 端 Cmd 风格快捷键与排除名单",
        keywords: "mac keymap cmd command 键位 排除",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Catalog,
        required_module: None,
        title: "常用目录",
        subtitle: "搜索并直达项目文件夹",
        keywords: "workspace folder dir 目录 文件夹 项目",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Catalog,
        required_module: None,
        title: "快捷网址",
        subtitle: "关键词直达常用网站与搜索",
        keywords: "quicklink url web 网址 链接 书签",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::WindowSnap,
        required_module: Some("builtin.window_mgr"),
        title: "窗口分屏与留缝",
        subtitle: "分屏边距与 16 项布局热键",
        keywords: "window snap gap 分屏 窗口 留缝 边距 左半屏 右半屏 最大化 居中",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Clipboard,
        required_module: Some("builtin.clipboard"),
        title: "剪贴板与智能条",
        subtitle: "30 秒快捷条、历史清理与隐私屏蔽",
        keywords: "clipboard history privacy 剪贴板 隐私 屏蔽 1password keepass bitwarden",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Ssh,
        required_module: Some("builtin.ssh"),
        title: "SSH 首选终端",
        subtitle: "选择连接主机时打开的终端",
        keywords: "ssh terminal 终端",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Lexicon,
        required_module: Some("builtin.lexicon"),
        title: "术语簿与模型服务",
        subtitle: "管理供应商、API Key、模型列表、熟区画像与词库数据",
        keywords: "lexicon glossary gemini deepseek openai api key base url model catalog refresh 术语簿 词典 词库 反查 密钥 供应商 模型 模型列表 刷新 画像",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::OcrTranslate,
        required_module: Some("builtin.ocr_translate"),
        title: "识字与翻译引擎状态",
        subtitle: "文字识别与离线翻译运行库检测",
        keywords: "ocr translate engine 识字 翻译 引擎 运行库",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::OcrTranslate,
        required_module: Some("builtin.ocr_translate"),
        title: "模型下载与更新",
        subtitle: "按需下载并校验 OCR / 翻译模型",
        keywords: "model download 模型 下载 进度 删除",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::OcrTranslate,
        required_module: Some("builtin.ocr_translate"),
        title: "下载源与内存回收",
        subtitle: "切换国内镜像源与空闲自动释放",
        keywords: "mirror modelscope huggingface idle 镜像 源 回收 内存",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::SyncData,
        required_module: Some("builtin.config_sync"),
        title: "多设备同步",
        subtitle: "无账号加密同步与快照回退",
        keywords: "sync chain device snapshot 同步 设备 短语 快照 回退",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::SyncData,
        required_module: None,
        title: "备份与迁移",
        subtitle: "导出或导入配置文件",
        keywords: "export import backup 导出 导入 备份 迁移",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Advanced,
        required_module: None,
        title: "功能模块开关",
        subtitle: "按需启用或停用内置功能模块",
        keywords: "module feature 模块 开关 插件 启用 停用",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Advanced,
        required_module: None,
        title: "系统权限",
        subtitle: "辅助功能与屏幕录制授权状态",
        keywords: "permission accessibility screen 权限 辅助功能 录屏 屏幕录制",
        open_config_dir: false,
    },
    SearchEntry {
        tab: SettingsTab::Advanced,
        required_module: None,
        title: "配置目录与热重载",
        subtitle: "~/.nookim 目录、Schema 与配置重载",
        keywords: "config dir folder reload schema 配置 目录 文件夹 位置 重载 高级",
        open_config_dir: false,
    },
];

impl NookimWindow {
    pub(crate) fn render_settings_stage(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let is_searching = !self.query.trim().is_empty();

        let make_nav_item = |tab: SettingsTab, cx: &mut Context<Self>| {
            let is_sel = !is_searching && tab == self.settings_tab;
            div()
                .id(("set-nav", tab as usize))
                .relative()
                .w_full()
                .min_w(px(0.0))
                .h(px(28.0))
                .flex_shrink_0()
                .pl(px(12.0))
                .pr(px(10.0))
                .rounded(px(7.0))
                .bg(if is_sel {
                    t.selected_bg
                } else {
                    rgba(0x00000000)
                })
                .border_1()
                .border_color(if is_sel {
                    t.selected_border
                } else {
                    rgba(0x00000000)
                })
                .flex()
                .items_center()
                .gap(px(9.0))
                .overflow_hidden()
                .cursor_pointer()
                .hover(|s| s.bg(t.selected_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let changed = this.settings_tab != tab || !this.query.is_empty();
                    if !changed {
                        return;
                    }
                    this.settings_tab = tab;
                    if tab == SettingsTab::Lexicon {
                        this.ensure_lexicon_key_loaded();
                    }
                    this.clear_settings_draft();
                    this.recording_action_id = None;
                    this.empty_subview_return_presses = 0;
                    if !this.query.is_empty() {
                        this.query.clear();
                        this.marked_range = None;
                    }
                    window.notify_text_input_changed(&this.focus_handle);
                    this.settings_tab_epoch = this.settings_tab_epoch.wrapping_add(1);
                    cx.notify();
                }))
                .when(is_sel, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(7.0))
                            .w(px(2.5))
                            .h(px(14.0))
                            .rounded(px(2.0))
                            .bg(t.accent_metallic),
                    )
                })
                .child(
                    svg()
                        .path(tab.icon_path())
                        .size(px(14.0))
                        .flex_shrink_0()
                        .text_color(if is_sel {
                            t.accent_metallic
                        } else {
                            t.text_muted
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(if is_sel {
                            t.text_primary
                        } else {
                            t.text_muted
                        })
                        .whitespace_nowrap()
                        .child(tab.label()),
                )
                .into_any_element()
        };

        let make_nav_section = |label: &'static str, first: bool| {
            div()
                .px(px(10.0))
                .when(!first, |el| el.mt(px(4.0)))
                .pb(px(1.0))
                .flex_shrink_0()
                .text_size(px(10.0))
                .text_color(t.text_muted)
                .whitespace_nowrap()
                .child(label)
        };

        let visible_dynamic_tabs: Vec<SettingsTab> = DYNAMIC_SETTINGS_TABS
            .iter()
            .copied()
            .filter(|tab| {
                tab.required_module_id()
                    .is_none_or(|mid| self.is_module_active(mid))
            })
            .collect();

        let mut nav_top = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(make_nav_section("通用", true))
            .child(make_nav_item(SettingsTab::General, cx))
            .child(make_nav_item(SettingsTab::Hotkeys, cx))
            .child(make_nav_item(SettingsTab::Catalog, cx));

        if !visible_dynamic_tabs.is_empty() {
            nav_top = nav_top.child(make_nav_section("功能", false));
            for tab in visible_dynamic_tabs {
                nav_top = nav_top.child(make_nav_item(tab, cx));
            }
        }

        nav_top = nav_top
            .child(make_nav_section("系统", false))
            .child(make_nav_item(SettingsTab::SyncData, cx))
            .child(make_nav_item(SettingsTab::Advanced, cx));

        let nav = div()
            .id("settings-nav-scroll")
            .w(px(168.0))
            .min_w(px(168.0))
            .max_w(px(168.0))
            .h_full()
            .flex_shrink_0()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .px(px(10.0))
            .py(px(10.0))
            .border_r_1()
            .border_color(t.hairline)
            .flex()
            .flex_col()
            .child(nav_top);

        let detail = if is_searching {
            self.render_settings_search_results(cx)
        } else {
            match self.settings_tab {
                SettingsTab::General => self.render_settings_general(cx),
                SettingsTab::Hotkeys => self.render_settings_hotkeys(cx),
                SettingsTab::Catalog => self.render_settings_catalog(cx),
                SettingsTab::WindowSnap => self.render_settings_window_snap(cx),
                SettingsTab::Clipboard => self.render_settings_clipboard(cx),
                SettingsTab::Ssh => self.render_settings_ssh(cx),
                SettingsTab::Lexicon => self.render_settings_lexicon(cx),
                SettingsTab::OcrTranslate => self.render_settings_ocr_translate(cx),
                SettingsTab::SyncData => self.render_settings_sync_data(cx),
                SettingsTab::Advanced => self.render_settings_advanced(cx),
            }
        };

        let scroll_key = if is_searching {
            99usize
        } else {
            self.settings_tab as usize
        };

        let animated_detail = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(detail)
            .with_animation(
                ("settings-tab-enter", self.settings_tab_epoch),
                NookimMotion::tab_transition_animation(),
                |el, v| el.opacity(0.68 + 0.32 * v).mt(px((1.0 - v) * 5.0)),
            );

        div()
            .w_full()
            .min_w(px(0.0))
            .flex_1()
            .flex()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(nav)
            .child(
                div()
                    .id(("settings-detail-scroll", scroll_key))
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .px(px(20.0))
                    .py(px(16.0))
                    .overflow_x_hidden()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .child(animated_detail),
            )
            .into_any_element()
    }

    fn render_settings_search_results(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let q = self.query.trim().to_ascii_lowercase();
        let raw_q = self.query.trim();
        let matched: Vec<&SearchEntry> = SETTINGS_SEARCH_INDEX
            .iter()
            .filter(|e| {
                e.required_module
                    .is_none_or(|mid| self.is_module_active(mid))
                    && (e.title.to_ascii_lowercase().contains(&q)
                        || e.title.contains(raw_q)
                        || e.subtitle.to_ascii_lowercase().contains(&q)
                        || e.subtitle.contains(raw_q)
                        || e.keywords.contains(&q)
                        || e.keywords.contains(raw_q))
            })
            .collect();

        if matched.is_empty() {
            return div()
                .flex()
                .flex_col()
                .gap(px(12.0))
                .child(self.render_page_header("搜索设置", format!("未找到与「{raw_q}」相关的选项")))
                .child(
                    div()
                        .py(px(28.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_xs()
                        .text_color(t.text_muted)
                        .child("试试搜索：主题、分屏、翻译、剪贴板、目录、权限"),
                )
                .into_any_element();
        }

        let rows: Vec<AnyElement> = matched
            .into_iter()
            .enumerate()
            .map(|(idx, entry)| {
                let tab = entry.tab;
                let open_dir = entry.open_config_dir;
                let badge = tab.label();
                div()
                    .id(("set-search-hit", idx))
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.selected_bg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if open_dir {
                            this.open_config_directory(cx);
                        } else {
                            this.settings_tab = tab;
                            if tab == SettingsTab::Lexicon {
                                this.ensure_lexicon_key_loaded();
                            }
                            this.clear_settings_draft();
                            this.query.clear();
                            this.marked_range = None;
                            window.notify_text_input_changed(&this.focus_handle);
                            this.settings_tab_epoch = this.settings_tab_epoch.wrapping_add(1);
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                svg()
                                    .path(if open_dir {
                                        "icons/folder.svg"
                                    } else {
                                        tab.icon_path()
                                    })
                                    .size(px(15.0))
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
                                            .child(entry.title),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.0))
                                            .text_color(t.text_muted)
                                            .child(entry.subtitle),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(t.keycap_bg)
                            .border_1()
                            .border_color(t.keycap_border)
                            .text_size(px(10.5))
                            .text_color(t.text_muted)
                            .whitespace_nowrap()
                            .child(if open_dir { "直达" } else { badge }),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("搜索结果", format!("找到 {} 项设置", rows.len())))
            .child(self.render_grouped_card(rows))
            .into_any_element()
    }

    fn render_page_header(
        &self,
        title: impl Into<SharedString>,
        subtitle: impl Into<SharedString>,
    ) -> AnyElement {
        let t = self.theme;
        let sub: SharedString = subtitle.into();
        div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(t.text_primary)
                    .child(title.into()),
            )
            .when(!sub.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.text_muted)
                        .child(sub),
                )
            })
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
            .w_full()
            .min_w(px(0.0))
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
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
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
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(desc_str),
                        )
                    }),
            )
            .child(div().flex_shrink_0().child(control))
            .into_any_element()
    }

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

    fn render_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<SharedString>,
        tone: ButtonTone,
        on_click: impl Fn(&mut Self, &gpui::ClickEvent, &mut gpui::Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let (bg, border, text_col) = match tone {
            ButtonTone::Primary => (t.accent_metallic, t.accent_metallic, t.window_bg),
            ButtonTone::Secondary => (t.keycap_bg, t.keycap_border, t.text_primary),
            ButtonTone::Danger => (t.keycap_bg, t.keycap_border, t.signal_err),
        };
        div()
            .id(id.into())
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(bg)
            .border_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.5))
            .text_color(text_col)
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(cx.listener(on_click))
            .child(label.into())
            .into_any_element()
    }

    fn render_segmented<T: Copy + PartialEq + 'static>(
        &self,
        prefix: &'static str,
        options: &[(T, &'static str)],
        selected: T,
        on_select: impl Fn(&mut Self, T, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let cb = std::rc::Rc::new(on_select);
        div()
            .p(px(2.0))
            .rounded(px(7.0))
            .bg(t.window_bg)
            .border_1()
            .border_color(t.hairline)
            .flex()
            .items_center()
            .gap(px(2.0))
            .children(options.iter().enumerate().map(|(i, &(val, label))| {
                let active = val == selected;
                let cb_i = cb.clone();
                div()
                    .id((prefix, i))
                    .h(px(22.0))
                    .px(px(9.0))
                    .rounded(px(5.0))
                    .bg(if active {
                        t.elevated_bg
                    } else {
                        rgba(0x00000000)
                    })
                    .border_1()
                    .border_color(if active {
                        t.selected_border
                    } else {
                        rgba(0x00000000)
                    })
                    .flex()
                    .items_center()
                    .text_size(px(11.0))
                    .text_color(if active {
                        t.text_primary
                    } else {
                        t.text_muted
                    })
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cb_i(this, val, cx);
                    }))
                    .child(label)
            }))
            .into_any_element()
    }

    fn render_inline_draft_box(
        &self,
        kind: SettingsDraftKind,
        placeholder: &'static str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let draft = self.settings_inline_draft.as_ref()?;
        if draft.kind != kind {
            return None;
        }
        let t = self.theme;
        let is_empty = draft.value.is_empty();

        let input_content = if is_empty {
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.accent_metallic)
                        .child("▎"),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.text_muted)
                        .whitespace_nowrap()
                        .child(placeholder),
                )
                .into_any_element()
        } else if let Some(r) = &self.settings_draft_marked_range {
            let s = clamp_char_boundary(&draft.value, r.start);
            let e = clamp_char_boundary(&draft.value, r.end).max(s);
            div()
                .flex()
                .items_center()
                .text_size(px(11.5))
                .text_color(t.text_primary)
                .whitespace_nowrap()
                .child(draft.value[..s].to_string())
                .child(
                    div()
                        .border_b_1()
                        .border_color(t.accent_metallic)
                        .text_color(t.accent_metallic)
                        .child(draft.value[s..e].to_string()),
                )
                .child(draft.value[e..].to_string())
                .child(div().text_color(t.accent_metallic).child("▎"))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .text_size(px(11.5))
                .text_color(t.text_primary)
                .whitespace_nowrap()
                .child(draft.value.clone())
                .child(div().text_color(t.accent_metallic).child("▎"))
                .into_any_element()
        };

        Some(
            div()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(t.elevated_bg)
                .border_1()
                .border_color(t.accent_metallic)
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id(("draft-input-box", kind as usize))
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(28.0))
                        .px(px(9.0))
                        .rounded(px(6.0))
                        .bg(t.window_bg)
                        .border_1()
                        .border_color(t.accent_metallic)
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.0))
                        .cursor_text()
                        .on_click(cx.listener(|this, _, window, cx| {
                            window.focus(&this.focus_handle, cx);
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .child(input_content),
                        ),
                )
                .child(self.render_button(
                    "draft-paste",
                    "粘贴",
                    ButtonTone::Secondary,
                    |this, _, window, cx| {
                        if let Some(item) = cx.read_from_clipboard()
                            && let Some(text) = item.text()
                            && let Some(draft) = this.settings_inline_draft.as_mut()
                        {
                            draft.value = text.trim().to_string();
                            this.settings_draft_marked_range = None;
                            window.focus(&this.focus_handle, cx);
                            window.notify_text_input_changed(&this.focus_handle);
                            cx.notify();
                        }
                    },
                    cx,
                ))
                .child(self.render_button(
                    "draft-save",
                    "保存",
                    ButtonTone::Primary,
                    |this, _, window, cx| {
                        this.commit_settings_inline_draft(cx);
                        window.notify_text_input_changed(&this.focus_handle);
                    },
                    cx,
                ))
                .child(self.render_button(
                    "draft-cancel",
                    "取消",
                    ButtonTone::Secondary,
                    |this, _, window, cx| {
                        this.clear_settings_draft();
                        window.notify_text_input_changed(&this.focus_handle);
                        cx.notify();
                    },
                    cx,
                ))
                .into_any_element(),
        )
    }

    fn render_theme_card(
        &self,
        id_prefix: &'static str,
        idx: usize,
        entry: &ThemeEntry,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let p = entry.palette;
        let theme_id = entry.id.clone();
        let is_dark = entry.is_dark;
        let name: SharedString = entry.name.clone().into();
        let is_custom = entry.is_custom;

        div()
            .id((id_prefix, idx))
            .flex_1()
            .min_w(px(0.0))
            .p(px(9.0))
            .rounded(px(9.0))
            .bg(if selected { t.selected_bg } else { t.elevated_bg })
            .border_1()
            .border_color(if selected {
                t.accent_metallic
            } else {
                t.hairline
            })
            .flex()
            .flex_col()
            .gap(px(7.0))
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.select_theme_id(&theme_id, is_dark, cx);
            }))
            .child(
                div()
                    .h(px(46.0))
                    .rounded(px(6.0))
                    .bg(p.window_bg)
                    .border_1()
                    .border_color(p.window_border)
                    .p(px(6.0))
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .h(px(10.0))
                            .rounded(px(3.0))
                            .bg(p.elevated_bg)
                            .border_1()
                            .border_color(p.hairline),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(div().w(px(10.0)).h(px(8.0)).rounded(px(2.0)).bg(p.accent_metallic))
                            .child(div().flex_1().h(px(8.0)).rounded(px(2.0)).bg(p.keycap_bg)),
                    )
                    .child(div().h(px(6.0)).w(px(64.0)).rounded(px(2.0)).bg(p.footer_bg)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.text_primary)
                                    .whitespace_nowrap()
                                    .child(name),
                            )
                            .when(is_custom, |el| {
                                el.child(
                                    div()
                                        .text_size(px(10.0))
                                        .text_color(t.text_muted)
                                        .whitespace_nowrap()
                                        .child("自定义"),
                                )
                            }),
                    )
                    .when(selected, |el| {
                        el.child(
                            svg()
                                .path("icons/check.svg")
                                .size(px(13.0))
                                .flex_shrink_0()
                                .text_color(t.accent_metallic),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_theme_grid(
        &self,
        id_prefix: &'static str,
        entries: Vec<&ThemeEntry>,
        selected_id: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut rows = Vec::new();
        for (chunk_idx, pair) in entries.chunks(2).enumerate() {
            let mut row = div().w_full().min_w(px(0.0)).flex().gap(px(10.0));
            for (sub, entry) in pair.iter().enumerate() {
                let is_sel = entry.id == selected_id;
                row = row.child(self.render_theme_card(
                    id_prefix,
                    chunk_idx * 2 + sub,
                    entry,
                    is_sel,
                    cx,
                ));
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            rows.push(row);
        }
        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(rows)
            .into_any_element()
    }

    fn render_settings_general(&self, cx: &mut Context<Self>) -> AnyElement {
        let app_count = self.runtime.launcher.app_count();

        let mode_row = self.render_grouped_card(vec![self.render_setting_row(
            "外观模式",
            "",
            self.render_segmented(
                "seg-appearance-mode",
                &[
                    (AppearanceMode::System, "跟随系统"),
                    (AppearanceMode::Dark, "深色"),
                    (AppearanceMode::Light, "浅色"),
                ],
                self.appearance_mode,
                |this, m, cx| this.set_appearance_mode(m, cx),
                cx,
            ),
        )]);

        let dark_entries = self.theme_registry.dark_entries();
        let light_entries = self.theme_registry.light_entries();

        let mut col = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("外观与常规", ""))
            .child(mode_row);

        match self.appearance_mode {
            AppearanceMode::System => {
                col = col
                    .child(self.render_group_label("深色主题"))
                    .child(self.render_theme_grid(
                        "card-theme-dark",
                        dark_entries,
                        &self.dark_theme_id,
                        cx,
                    ))
                    .child(self.render_group_label("浅色主题"))
                    .child(self.render_theme_grid(
                        "card-theme-light",
                        light_entries,
                        &self.light_theme_id,
                        cx,
                    ));
            }
            AppearanceMode::Dark => {
                col = col
                    .child(self.render_group_label("深色主题"))
                    .child(self.render_theme_grid(
                        "card-theme-dark",
                        dark_entries,
                        &self.dark_theme_id,
                        cx,
                    ));
            }
            AppearanceMode::Light => {
                col = col
                    .child(self.render_group_label("浅色主题"))
                    .child(self.render_theme_grid(
                        "card-theme-light",
                        light_entries,
                        &self.light_theme_id,
                        cx,
                    ));
            }
        }

        col.child(self.render_group_label("常规"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "失焦自动收起",
                    "",
                    self.render_toggle_switch(
                        "sw-blur",
                        self.blur_to_hide,
                        |this, _, _, cx| this.toggle_blur_to_hide(cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    "开机自动启动",
                    "",
                    self.render_toggle_switch(
                        "sw-autostart",
                        self.autostart_enabled,
                        |this, _, _, cx| this.toggle_autostart(cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    format!("已索引 {app_count} 个应用"),
                    "",
                    self.render_button(
                        "btn-rescan-apps",
                        "重新扫描",
                        ButtonTone::Secondary,
                        |this, _, _, cx| this.rescan_apps(cx),
                        cx,
                    ),
                ),
            ]))
            .into_any_element()
    }

    fn render_hotkey_chip_row(
        &self,
        id_prefix: &'static str,
        idx: usize,
        title: &'static str,
        action_id: &'static str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let is_macos = cfg!(target_os = "macos");
        let recording = self.recording_action_id.as_deref() == Some(action_id);
        let (label, has_binding, conflict) = self
            .runtime
            .hotkeys
            .lock()
            .ok()
            .and_then(|r| {
                r.get(action_id).map(|e| {
                    let lbl = e
                        .binding
                        .as_ref()
                        .map(|b| b.display(is_macos))
                        .unwrap_or_else(|| "未绑定".into());
                    let has = e.binding.is_some();
                    let note = match &e.state {
                        nookim_sdk::HotkeyRegistrationState::Conflict(c) => Some(c.summary()),
                        _ => None,
                    };
                    (lbl, has, note)
                })
            })
            .unwrap_or_else(|| ("未绑定".into(), false, None));

        let chip = div()
            .id((id_prefix, idx))
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(6.0))
            .bg(if recording {
                t.accent_metallic
            } else {
                t.keycap_bg
            })
            .border_1()
            .border_color(if recording {
                t.accent_metallic
            } else if conflict.is_some() {
                t.signal_err
            } else {
                t.keycap_border
            })
            .flex()
            .items_center()
            .text_size(px(11.0))
            .text_color(if recording {
                t.window_bg
            } else if has_binding {
                t.text_primary
            } else {
                t.text_muted
            })
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_hotkey_recording(action_id, cx);
            }))
            .child(if recording {
                "按组合键…".to_string()
            } else {
                label
            });

        let clear_btn = has_binding.then(|| {
            div()
                .id((id_prefix, idx + 100))
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.selected_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.clear_hotkey(action_id, cx);
                }))
                .child(svg().path("icons/x.svg").size(px(11.0)).text_color(t.text_muted))
        });

        let right = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .child(chip)
            .when_some(clear_btn, |el, b| el.child(b))
            .when(!compact, |el| {
                el.child(self.render_button(
                    (id_prefix, idx + 200),
                    "默认",
                    ButtonTone::Secondary,
                    move |this, _, _, cx| this.reset_hotkey_default(action_id, cx),
                    cx,
                ))
            })
            .into_any_element();

        if compact {
            div()
                .flex_1()
                .min_w(px(0.0))
                .px(px(12.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(t.elevated_bg)
                .border_1()
                .border_color(if conflict.is_some() {
                    t.signal_err
                } else {
                    t.hairline
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.text_primary)
                        .whitespace_nowrap()
                        .child(title),
                )
                .child(right)
                .into_any_element()
        } else {
            self.render_setting_row(
                title,
                conflict.unwrap_or_default(),
                right,
            )
        }
    }

    fn render_settings_hotkeys(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let conflict_note = self.runtime.daemon.hotkey_status().conflict_note;
        let mut core_rows = vec![self.render_hotkey_chip_row(
            "core-hk",
            0,
            "唤出 / 隐藏桌角",
            ACTION_LAUNCHER_TOGGLE,
            false,
            cx,
        )];
        if self.is_module_active("builtin.screenshot") {
            core_rows.push(self.render_hotkey_chip_row(
                "core-hk",
                1,
                "框选截屏与钉图",
                ACTION_SCREENSHOT_CAPTURE,
                false,
                cx,
            ));
        }
        if self.is_module_active("builtin.clipboard") {
            core_rows.push(self.render_hotkey_chip_row(
                "core-hk",
                2,
                "打开剪贴板历史",
                ACTION_CLIPBOARD_OPEN,
                false,
                cx,
            ));
        }

        #[cfg_attr(not(target_os = "windows"), allow(unused_mut))]
        let mut col = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("快捷键", ""))
            .when_some(conflict_note, |c, note| {
                c.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.signal_err)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(px(11.5))
                        .child(
                            svg()
                                .path("icons/alert-triangle.svg")
                                .size(px(14.0))
                                .text_color(t.signal_err),
                        )
                        .child(div().text_color(t.text_primary).child(note)),
                )
            })
            .child(self.render_group_label("全局快捷键"))
            .child(self.render_grouped_card(core_rows));

        #[cfg(target_os = "windows")]
        {
            col = col.child(self.render_windows_mac_keymap_section(cx));
        }

        col.into_any_element()
    }

    fn render_window_snap_diagram(&self, act: WindowSnapAction, gap_px: u32) -> AnyElement {
        let t = self.theme;
        match act {
            WindowSnapAction::PrevDisplay | WindowSnapAction::NextDisplay => {
                let is_prev = matches!(act, WindowSnapAction::PrevDisplay);
                let make_screen = |filled: bool| {
                    div()
                        .w(px(15.0))
                        .h(px(13.0))
                        .flex_shrink_0()
                        .rounded(px(3.0))
                        .bg(t.window_bg)
                        .border_1()
                        .border_color(t.keycap_border)
                        .p(px(2.0))
                        .when(filled, |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .h_full()
                                    .rounded(px(1.5))
                                    .bg(t.accent_metallic),
                            )
                        })
                };
                div()
                    .w(px(40.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(make_screen(is_prev))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(9.0))
                            .text_color(t.text_muted)
                            .child(if is_prev { "←" } else { "→" }),
                    )
                    .child(make_screen(!is_prev))
                    .into_any_element()
            }
            WindowSnapAction::Restore => div()
                .w(px(40.0))
                .h(px(26.0))
                .flex_shrink_0()
                .rounded(px(4.5))
                .bg(t.window_bg)
                .border_1()
                .border_color(t.keycap_border)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path("icons/undo.svg")
                        .size(px(12.0))
                        .text_color(t.accent_metallic),
                )
                .into_any_element(),
            _ => {
                let pad = if gap_px == 0 { px(2.0) } else { px(3.5) };
                let mut canvas = div().relative().w_full().h_full();

                match act {
                    WindowSnapAction::TopLeft
                    | WindowSnapAction::TopRight
                    | WindowSnapAction::BottomLeft
                    | WindowSnapAction::BottomRight => {
                        canvas = canvas
                            .child(
                                div()
                                    .absolute()
                                    .left(px(0.0))
                                    .right(px(0.0))
                                    .top(relative(0.5))
                                    .h(px(1.0))
                                    .bg(t.hairline),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .bottom(px(0.0))
                                    .left(relative(0.5))
                                    .w(px(1.0))
                                    .bg(t.hairline),
                            );
                    }
                    WindowSnapAction::FirstThird
                    | WindowSnapAction::CenterThird
                    | WindowSnapAction::LastThird => {
                        canvas = canvas
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .bottom(px(0.0))
                                    .left(relative(1.0 / 3.0))
                                    .w(px(1.0))
                                    .bg(t.hairline),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .top(px(0.0))
                                    .bottom(px(0.0))
                                    .left(relative(2.0 / 3.0))
                                    .w(px(1.0))
                                    .bg(t.hairline),
                            );
                    }
                    _ => {}
                }

                let block = div().absolute().rounded(px(2.0)).bg(t.accent_metallic);
                let positioned = match act {
                    WindowSnapAction::LeftHalf => {
                        block.left(px(0.0)).top(px(0.0)).w(relative(0.49)).h_full()
                    }
                    WindowSnapAction::RightHalf => block
                        .right(px(0.0))
                        .top(px(0.0))
                        .w(relative(0.49))
                        .h_full(),
                    WindowSnapAction::TopHalf => {
                        block.left(px(0.0)).top(px(0.0)).w_full().h(relative(0.48))
                    }
                    WindowSnapAction::BottomHalf => block
                        .left(px(0.0))
                        .bottom(px(0.0))
                        .w_full()
                        .h(relative(0.48)),
                    WindowSnapAction::Maximize => block.left(px(0.0)).top(px(0.0)).w_full().h_full(),
                    WindowSnapAction::Center => block
                        .left(relative(0.20))
                        .top(relative(0.18))
                        .w(relative(0.60))
                        .h(relative(0.64)),
                    WindowSnapAction::TopLeft => block
                        .left(px(0.0))
                        .top(px(0.0))
                        .w(relative(0.48))
                        .h(relative(0.47)),
                    WindowSnapAction::TopRight => block
                        .right(px(0.0))
                        .top(px(0.0))
                        .w(relative(0.48))
                        .h(relative(0.47)),
                    WindowSnapAction::BottomLeft => block
                        .left(px(0.0))
                        .bottom(px(0.0))
                        .w(relative(0.48))
                        .h(relative(0.47)),
                    WindowSnapAction::BottomRight => block
                        .right(px(0.0))
                        .bottom(px(0.0))
                        .w(relative(0.48))
                        .h(relative(0.47)),
                    WindowSnapAction::FirstThird => {
                        block.left(px(0.0)).top(px(0.0)).w(relative(0.32)).h_full()
                    }
                    WindowSnapAction::CenterThird => block
                        .left(relative(0.34))
                        .top(px(0.0))
                        .w(relative(0.32))
                        .h_full(),
                    WindowSnapAction::LastThird => block
                        .right(px(0.0))
                        .top(px(0.0))
                        .w(relative(0.32))
                        .h_full(),
                    WindowSnapAction::PrevDisplay
                    | WindowSnapAction::NextDisplay
                    | WindowSnapAction::Restore => unreachable!(),
                };

                div()
                    .w(px(40.0))
                    .h(px(26.0))
                    .flex_shrink_0()
                    .rounded(px(4.5))
                    .bg(t.window_bg)
                    .border_1()
                    .border_color(t.keycap_border)
                    .p(pad)
                    .child(canvas.child(positioned))
                    .into_any_element()
            }
        }
    }

    fn render_window_snap_tile(
        &self,
        idx: usize,
        act: WindowSnapAction,
        gap_px: u32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let action_id = act.action_id();
        let is_macos = cfg!(target_os = "macos");
        let recording = self.recording_action_id.as_deref() == Some(action_id);
        let (label, has_binding, has_conflict) = self
            .runtime
            .hotkeys
            .lock()
            .ok()
            .and_then(|r| {
                r.get(action_id).map(|e| {
                    let lbl = e
                        .binding
                        .as_ref()
                        .map(|b| b.display(is_macos))
                        .unwrap_or_else(|| "未绑定".into());
                    let has = e.binding.is_some();
                    let conflict =
                        matches!(e.state, nookim_sdk::HotkeyRegistrationState::Conflict(_));
                    (lbl, has, conflict)
                })
            })
            .unwrap_or_else(|| ("未绑定".into(), false, false));

        let chip = div()
            .id(("snap-hk", idx))
            .h(px(26.0))
            .px(px(9.0))
            .rounded(px(6.0))
            .bg(if recording {
                t.accent_metallic
            } else {
                t.keycap_bg
            })
            .border_1()
            .border_color(if recording {
                t.accent_metallic
            } else {
                t.keycap_border
            })
            .flex()
            .items_center()
            .text_size(px(11.0))
            .text_color(if recording {
                t.window_bg
            } else if has_binding {
                t.text_primary
            } else {
                t.text_muted
            })
            .whitespace_nowrap()
            .cursor_pointer()
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_hotkey_recording(action_id, cx);
            }))
            .child(if recording {
                "按组合键…".to_string()
            } else {
                label
            });

        let clear_btn = has_binding.then(|| {
            div()
                .id(("snap-hk-clear", idx))
                .w(px(20.0))
                .h(px(20.0))
                .rounded(px(5.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(t.selected_bg))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.clear_hotkey(action_id, cx);
                }))
                .child(
                    svg()
                        .path("icons/x.svg")
                        .size(px(11.0))
                        .text_color(t.text_muted),
                )
        });

        div()
            .flex_1()
            .min_w(px(0.0))
            .h(px(44.0))
            .px(px(12.0))
            .rounded(px(8.0))
            .bg(t.elevated_bg)
            .border_1()
            .border_color(t.hairline)
            .hover(|s| s.border_color(t.keycap_border))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(self.render_window_snap_diagram(act, gap_px))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .when(has_conflict, |el| {
                        el.child(
                            div()
                                .w(px(5.0))
                                .h(px(5.0))
                                .flex_shrink_0()
                                .rounded(px(99.0))
                                .bg(t.signal_err),
                        )
                    })
                    .child(chip)
                    .when_some(clear_btn, |el, b| el.child(b)),
            )
            .into_any_element()
    }

    fn render_settings_window_snap(&self, cx: &mut Context<Self>) -> AnyElement {
        const SNAP_GROUPS: &[(&str, &[WindowSnapAction])] = &[
            (
                "半屏与全屏",
                &[
                    WindowSnapAction::LeftHalf,
                    WindowSnapAction::RightHalf,
                    WindowSnapAction::TopHalf,
                    WindowSnapAction::BottomHalf,
                    WindowSnapAction::Maximize,
                    WindowSnapAction::Center,
                ],
            ),
            (
                "四分屏",
                &[
                    WindowSnapAction::TopLeft,
                    WindowSnapAction::TopRight,
                    WindowSnapAction::BottomLeft,
                    WindowSnapAction::BottomRight,
                ],
            ),
            (
                "三分屏",
                &[
                    WindowSnapAction::FirstThird,
                    WindowSnapAction::CenterThird,
                    WindowSnapAction::LastThird,
                ],
            ),
            (
                "显示器与还原",
                &[
                    WindowSnapAction::PrevDisplay,
                    WindowSnapAction::NextDisplay,
                    WindowSnapAction::Restore,
                ],
            ),
        ];

        let t = self.theme;
        let gap_px = self
            .runtime
            .config
            .lock()
            .map(|c| c.shared.window_gap_px)
            .unwrap_or(0);
        let gap_val = if gap_px == 0 { 0u32 } else { 6u32 };

        let has_any_conflict = self.runtime.hotkeys.lock().ok().is_some_and(|r| {
            WindowSnapAction::ALL.iter().any(|act| {
                r.get(act.action_id()).is_some_and(|e| {
                    matches!(e.state, nookim_sdk::HotkeyRegistrationState::Conflict(_))
                })
            })
        });
        let need_ax_permission = matches!(
            self.runtime
                .platform
                .inspect_permissions()
                .state_of(PermissionKind::Accessibility),
            PermissionState::Denied | PermissionState::StaleSignature
        );

        let mut tile_idx = 0usize;
        let mut sections = Vec::with_capacity(SNAP_GROUPS.len());
        for &(group_label, actions) in SNAP_GROUPS {
            let mut rows = Vec::new();
            for pair in actions.chunks(2) {
                let mut row = div().w_full().flex().gap(px(8.0));
                for &act in pair {
                    row = row.child(self.render_window_snap_tile(tile_idx, act, gap_px, cx));
                    tile_idx += 1;
                }
                if pair.len() == 1 {
                    row = row.child(div().flex_1().min_w(px(0.0)));
                }
                rows.push(row);
            }
            sections.push(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(self.render_group_label(group_label))
                    .children(rows),
            );
        }

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(self.render_page_header("窗口分屏", ""))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(self.render_segmented(
                                "seg-gap",
                                &[(0u32, "紧贴 0px"), (6u32, "留缝 6px")],
                                gap_val,
                                |this, v, cx| this.set_window_gap_px(v, cx),
                                cx,
                            ))
                            .child(self.render_button(
                                "btn-reset-all-snaps",
                                "恢复默认",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.reset_all_window_snap_hotkeys(cx),
                                cx,
                            )),
                    ),
            )
            .when(need_ax_permission, |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.signal_err)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w(px(0.0))
                                .child(
                                    svg()
                                        .path("icons/alert-triangle.svg")
                                        .size(px(13.0))
                                        .flex_shrink_0()
                                        .text_color(t.signal_err),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_primary)
                                        .child("尚未授予「辅助功能」权限，分屏快捷键暂无法移动其它应用窗口"),
                                ),
                        )
                        .child(self.render_button(
                            "btn-snap-grant-ax",
                            "前往授权",
                            ButtonTone::Primary,
                            |this, _, _, cx| {
                                this.open_system_permission(PermissionKind::Accessibility, cx);
                            },
                            cx,
                        )),
                )
            })
            .when(has_any_conflict, |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path("icons/alert-triangle.svg")
                                .size(px(13.0))
                                .flex_shrink_0()
                                .text_color(t.text_muted),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .text_color(t.text_muted)
                                .child("部分快捷键已被系统或其它应用占用，点击键帽可改绑"),
                        ),
                )
            })
            .children(sections)
            .into_any_element()
    }

    #[cfg(target_os = "windows")]
    fn render_windows_mac_keymap_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let state = self.runtime.keymap.state();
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

        let mut rows = vec![self.render_setting_row(
            "Mac Command 键位",
            format!("当前状态：{}", state.display_label()),
            self.render_toggle_switch(
                "sw-keymap-enable",
                is_running,
                |this, _, _, cx| this.toggle_keymap_enabled(cx),
                cx,
            ),
        )];
        if is_running {
            rows.push(self.render_setting_row(
                "运行控制",
                "逃生键：LCtrl + Space + Esc",
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.render_button(
                        "btn-km-pause",
                        if is_paused { "恢复" } else { "暂停" },
                        ButtonTone::Secondary,
                        |this, _, _, cx| this.toggle_keymap_pause(cx),
                        cx,
                    ))
                    .child(self.render_button(
                        "btn-km-estop",
                        "紧急停止",
                        ButtonTone::Danger,
                        |this, _, _, cx| this.emergency_stop_keymap(cx),
                        cx,
                    ))
                    .into_any_element(),
            ));
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .pt(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("Mac 键位（Windows）"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(self.render_button(
                                "btn-add-km-ex-inline",
                                "+ 添加排除",
                                ButtonTone::Secondary,
                                |this, _, window, cx| {
                                    this.clear_settings_draft();
                                    this.settings_inline_draft = Some(SettingsInlineDraft {
                                        kind: SettingsDraftKind::KeymapExcludedApp,
                                        value: String::new(),
                                    });
                                    window.focus(&this.focus_handle, cx);
                                    window.notify_text_input_changed(&this.focus_handle);
                                    cx.notify();
                                },
                                cx,
                            ))
                            .child(self.render_button(
                                "btn-add-km-ex-clip",
                                "读剪贴板",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.add_excluded_app_from_clipboard(cx),
                                cx,
                            )),
                    ),
            )
            .when(kanata_running, |el| {
                el.child(
                    div()
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.signal_err)
                        .text_size(px(11.5))
                        .text_color(t.text_primary)
                        .child("检测到 Kanata 正在运行，请先退出后再启用"),
                )
            })
            .child(self.render_grouped_card(rows))
            .when_some(
                self.render_inline_draft_box(
                    SettingsDraftKind::KeymapExcludedApp,
                    "输入进程名（如 mstsc.exe）后回车保存",
                    cx,
                ),
                |el, box_el| el.child(box_el),
            )
            .when(!excluded.is_empty(), |el| {
                el.child(div().flex().flex_wrap().gap(px(6.0)).children(
                    excluded.into_iter().enumerate().map(|(idx, app)| {
                        let del = app.clone();
                        div()
                            .id(("rm-km-ex", idx))
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.elevated_bg)
                            .border_1()
                            .border_color(t.hairline)
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .text_size(px(11.0))
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.remove_excluded_app(&del, cx);
                            }))
                            .child(div().text_color(t.text_primary).child(app))
                            .child(div().text_color(t.text_muted).child("×"))
                    }),
                ))
            })
            .into_any_element()
    }

    fn render_settings_catalog(&self, cx: &mut Context<Self>) -> AnyElement {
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
                            .unwrap_or_else(|| "待绑定本机路径".into());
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
                "",
                div().into_any_element(),
            )]
        } else {
            workspaces
                .into_iter()
                .enumerate()
                .map(|(idx, (id, label, path))| {
                    self.render_setting_row(
                        label,
                        path,
                        self.render_button(
                            ("rm-ws", idx),
                            "移除",
                            ButtonTone::Secondary,
                            move |this, _, _, cx| this.remove_workspace(&id, cx),
                            cx,
                        ),
                    )
                })
                .collect()
        };

        let ql_rows: Vec<AnyElement> = if quicklinks.is_empty() {
            vec![self.render_setting_row(
                "暂无快捷网址",
                "",
                div().into_any_element(),
            )]
        } else {
            quicklinks
                .into_iter()
                .enumerate()
                .map(|(idx, (id, title, kw, url))| {
                    let ctrl = div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .when(!kw.is_empty(), |el| el.child(self.render_keycap(kw, false)))
                        .child(self.render_button(
                            ("rm-ql", idx),
                            "移除",
                            ButtonTone::Secondary,
                            move |this, _, _, cx| this.remove_quicklink(&id, cx),
                            cx,
                        ))
                        .into_any_element();
                    self.render_setting_row(title, url, ctrl)
                })
                .collect()
        };

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("搜索与入口", ""))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("常用目录"))
                    .child(self.render_button(
                        "btn-add-ws-inline",
                        "+ 添加",
                        ButtonTone::Secondary,
                        |this, _, window, cx| {
                            this.clear_settings_draft();
                            this.settings_inline_draft = Some(SettingsInlineDraft {
                                kind: SettingsDraftKind::WorkspacePath,
                                value: String::new(),
                            });
                            window.focus(&this.focus_handle, cx);
                            window.notify_text_input_changed(&this.focus_handle);
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .when_some(
                self.render_inline_draft_box(
                    SettingsDraftKind::WorkspacePath,
                    "输入或粘贴本机目录路径后回车保存",
                    cx,
                ),
                |el, box_el| el.child(box_el),
            )
            .child(self.render_grouped_card(ws_rows))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(self.render_group_label("快捷网址"))
                    .child(self.render_button(
                        "btn-add-ql-inline",
                        "+ 添加",
                        ButtonTone::Secondary,
                        |this, _, window, cx| {
                            this.clear_settings_draft();
                            this.settings_inline_draft = Some(SettingsInlineDraft {
                                kind: SettingsDraftKind::QuicklinkUrl,
                                value: String::new(),
                            });
                            window.focus(&this.focus_handle, cx);
                            window.notify_text_input_changed(&this.focus_handle);
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .when_some(
                self.render_inline_draft_box(
                    SettingsDraftKind::QuicklinkUrl,
                    "输入 http(s):// 网址（支持 {query}）后回车保存",
                    cx,
                ),
                |el, box_el| el.child(box_el),
            )
            .child(self.render_grouped_card(ql_rows))
            .into_any_element()
    }

    fn render_settings_clipboard(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (smart_enabled, clip_excluded) = self
            .runtime
            .config
            .lock()
            .map(|cfg| {
                (
                    cfg.shared.clipboard_smart_suggest,
                    cfg.shared.clipboard_excluded_apps.clone(),
                )
            })
            .unwrap_or((true, Vec::new()));

        let clip_count = self.runtime.clipboard.count();
        let missing_presets: Vec<&'static str> = PASSWORD_MANAGER_PRESETS
            .iter()
            .copied()
            .filter(|p| !clip_excluded.iter().any(|x| x.eq_ignore_ascii_case(p)))
            .collect();

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("剪贴板", ""))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "30 秒智能动作条",
                    "",
                    self.render_toggle_switch(
                        "sw-clip-suggest",
                        smart_enabled,
                        |this, _, _, cx| this.toggle_clipboard_smart_suggest(cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    format!("本地历史（{clip_count} 条）"),
                    "",
                    self.render_button(
                        "btn-clip-clear-all",
                        "清空未置顶",
                        ButtonTone::Danger,
                        |this, _, _, cx| this.clear_unpinned_clipboard(cx),
                        cx,
                    ),
                ),
            ]))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(self.render_group_label("隐私屏蔽应用"))
                    .child(self.render_button(
                        "btn-add-clip-ex-inline",
                        "+ 添加",
                        ButtonTone::Secondary,
                        |this, _, window, cx| {
                            this.clear_settings_draft();
                            this.settings_inline_draft = Some(SettingsInlineDraft {
                                kind: SettingsDraftKind::ClipboardExcludedApp,
                                value: String::new(),
                            });
                            window.focus(&this.focus_handle, cx);
                            window.notify_text_input_changed(&this.focus_handle);
                            cx.notify();
                        },
                        cx,
                    )),
            )
            .when_some(
                self.render_inline_draft_box(
                    SettingsDraftKind::ClipboardExcludedApp,
                    "输入进程名（如 1Password）后回车保存",
                    cx,
                ),
                |el, box_el| el.child(box_el),
            )
            .child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .bg(t.elevated_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div().flex().flex_wrap().gap(px(6.0)).children(
                            clip_excluded.into_iter().enumerate().map(|(idx, app)| {
                                let del = app.clone();
                                div()
                                    .id(("rm-clip-ex", idx))
                                    .h(px(24.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(px(11.0))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.remove_clipboard_excluded(&del, cx);
                                    }))
                                    .child(div().text_color(t.text_primary).child(app))
                                    .child(div().text_color(t.text_muted).child("×"))
                            }),
                        ),
                    )
                    .when(!missing_presets.is_empty(), |el| {
                        el.child(
                            div()
                                .pt(px(6.0))
                                .border_t_1()
                                .border_color(t.hairline)
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(t.text_muted)
                                        .child("快捷添加："),
                                )
                                .children(missing_presets.into_iter().enumerate().map(
                                    |(i, preset)| {
                                        div()
                                            .id(("clip-preset", i))
                                            .h(px(22.0))
                                            .px(px(7.0))
                                            .rounded(px(5.0))
                                            .bg(t.window_bg)
                                            .border_1()
                                            .border_color(t.hairline)
                                            .flex()
                                            .items_center()
                                            .text_size(px(10.5))
                                            .text_color(t.text_muted)
                                            .cursor_pointer()
                                            .hover(|s| s.text_color(t.text_primary))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.add_clipboard_excluded_app(preset, cx);
                                            }))
                                            .child(format!("+ {preset}"))
                                    },
                                )),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_settings_ssh(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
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
        let ssh_seg_opts: Vec<(&'static str, &'static str)> = ssh_opts.to_vec();
        let cur_ssh_static = ssh_seg_opts
            .iter()
            .find(|(id, _)| id.eq_ignore_ascii_case(&current_ssh_term))
            .map(|(id, _)| *id)
            .unwrap_or_else(|| ssh_seg_opts.first().map(|(id, _)| *id).unwrap_or(""));

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("SSH", ""))
            .child(self.render_group_label("默认终端"))
            .child(
                div()
                    .w_full()
                    .p(px(12.0))
                    .rounded(px(9.0))
                    .bg(t.elevated_bg)
                    .border_1()
                    .border_color(t.hairline)
                    .flex()
                    .flex_wrap()
                    .gap(px(6.0))
                    .children(ssh_seg_opts.iter().enumerate().map(|(i, &(opt_id, label))| {
                        let active = opt_id == cur_ssh_static;
                        let opt_owned = opt_id.to_string();
                        div()
                            .id(("ssh-term-pill", i))
                            .h(px(26.0))
                            .px(px(10.0))
                            .rounded(px(6.0))
                            .bg(if active {
                                t.accent_metallic
                            } else {
                                t.keycap_bg
                            })
                            .border_1()
                            .border_color(if active {
                                t.accent_metallic
                            } else {
                                t.keycap_border
                            })
                            .flex()
                            .items_center()
                            .text_size(px(11.5))
                            .text_color(if active {
                                t.window_bg
                            } else {
                                t.text_primary
                            })
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_ssh_terminal_app(Some(opt_owned.clone()), cx);
                            }))
                            .child(label)
                    })),
            )
            .into_any_element()
    }

    fn render_settings_ocr_translate(&self, cx: &mut Context<Self>) -> AnyElement {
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

        let status_tile = |title: &'static str, ok: bool, ok_text: &'static str, miss_text: &'static str| {
            div()
                .flex_1()
                .px(px(12.0))
                .py(px(10.0))
                .rounded(px(9.0))
                .bg(t.elevated_bg)
                .border_1()
                .border_color(t.hairline)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            svg()
                                .path(if ok {
                                    "icons/check.svg"
                                } else {
                                    "icons/alert-triangle.svg"
                                })
                                .size(px(14.0))
                                .text_color(if ok {
                                    t.signal_ok
                                } else {
                                    t.accent_metallic
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(t.text_primary)
                                .child(title),
                        ),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(if ok { t.text_muted } else { t.signal_err })
                        .whitespace_nowrap()
                        .child(if ok { ok_text } else { miss_text }),
                )
        };

        let asset_cards: Vec<AnyElement> = [
            ModelAssetId::PpOcrV5Mobile,
            ModelAssetId::HyMt3Q4Km,
            ModelAssetId::HyMt2Light2Bit,
        ]
        .into_iter()
        .enumerate()
        .map(|(idx, id)| {
            let status = self.runtime.model_hub.asset_status(id);
            let progress_pct = match &status {
                AssetStatus::Downloading(p) => Some(p.fraction().clamp(0.0, 1.0)),
                _ => None,
            };
            let desc = match &status {
                AssetStatus::NotDownloaded => format!("约 {} · 首次使用自动下载", id.size_label()),
                AssetStatus::Downloading(p) => format!(
                    "{:.0}% · {:.1} MB/s · {}",
                    p.fraction() * 100.0,
                    p.speed_bps as f64 / (1024.0 * 1024.0),
                    p.source_label
                ),
                AssetStatus::Verifying => "正在校验文件完整性…".into(),
                AssetStatus::Ready => format!("已就绪 · {}", id.size_label()),
                AssetStatus::Failed(e) => format!("下载失败：{e}"),
            };

            let action_el = match &status {
                AssetStatus::Ready => self.render_button(
                    ("ai-del", idx),
                    "删除",
                    ButtonTone::Danger,
                    move |this, _, _, cx| {
                        let _ = this.runtime.model_hub.delete_asset(id);
                        this.status_hint = Some(format!("已清理 {} 缓存", id.display_name()));
                        cx.notify();
                    },
                    cx,
                ),
                AssetStatus::Downloading(_) | AssetStatus::Verifying => self.render_button(
                    ("ai-cancel", idx),
                    "取消",
                    ButtonTone::Secondary,
                    move |this, _, _, cx| {
                        this.runtime.model_hub.cancel_download(id);
                        cx.notify();
                    },
                    cx,
                ),
                AssetStatus::NotDownloaded => self.render_button(
                    ("ai-dl", idx),
                    "立即下载",
                    ButtonTone::Primary,
                    move |this, _, _, cx| {
                        this.runtime.model_hub.start_download_async(id);
                        cx.notify();
                    },
                    cx,
                ),
                AssetStatus::Failed(_) => self.render_button(
                    ("ai-retry", idx),
                    "重试",
                    ButtonTone::Primary,
                    move |this, _, _, cx| {
                        this.runtime.model_hub.start_download_async(id);
                        cx.notify();
                    },
                    cx,
                ),
            };

            div()
                .px(px(14.0))
                .py(px(11.0))
                .flex()
                .flex_col()
                .gap(px(7.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.0))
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
                                        .child(id.display_name()),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .child(desc),
                                ),
                        )
                        .child(action_el),
                )
                .when_some(progress_pct, |el, pct| {
                    let bar_w = (430.0 * pct).max(4.0);
                    el.child(
                        div()
                            .w_full()
                            .h(px(4.0))
                            .rounded(px(99.0))
                            .bg(t.window_bg)
                            .overflow_hidden()
                            .child(
                                div()
                                    .h_full()
                                    .w(px(bar_w))
                                    .rounded(px(99.0))
                                    .bg(t.accent_metallic),
                            ),
                    )
                })
                .into_any_element()
        })
        .collect();

        let idle_val = match idle_secs {
            120 => 120u64,
            300 => 300u64,
            _ => 180u64,
        };
        let tier_val = match cur_tier {
            ModelAssetId::HyMt2Light2Bit => ModelAssetId::HyMt2Light2Bit,
            _ => ModelAssetId::HyMt3Q4Km,
        };

        div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("识字与翻译", ""))
            .child(
                div()
                    .flex()
                    .gap(px(10.0))
                    .child(status_tile("文字识别引擎", ort_ok, "已就绪", "缺少运行库"))
                    .child(status_tile("离线翻译引擎", llama_ok, "已就绪", "缺少运行库")),
            )
            .child(self.render_group_label("离线模型"))
            .child(self.render_grouped_card(asset_cards))
            .child(self.render_group_label("下载与内存偏好"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "下载源",
                    custom_url.unwrap_or_default(),
                    self.render_segmented(
                        "seg-ai-mirror",
                        &[
                            (ModelMirror::ModelScope, "国内镜像"),
                            (ModelMirror::HuggingFace, "HuggingFace"),
                            (ModelMirror::Custom, "自定义"),
                        ],
                        mirror,
                        |this, m, cx| this.set_ai_model_mirror(m, cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    "默认翻译模型",
                    "",
                    self.render_segmented(
                        "seg-ai-tier",
                        &[
                            (ModelAssetId::HyMt3Q4Km, "标准推荐"),
                            (ModelAssetId::HyMt2Light2Bit, "轻量省内存"),
                        ],
                        tier_val,
                        |this, tier, cx| this.set_ai_translate_tier(tier, cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    "空闲释放内存",
                    "",
                    self.render_segmented(
                        "seg-ai-idle",
                        &[(120u64, "2 分钟"), (180u64, "3 分钟"), (300u64, "5 分钟")],
                        idle_val,
                        |this, s, cx| this.set_ai_idle_unload_secs(s, cx),
                        cx,
                    ),
                ),
            ]))
            .into_any_element()
    }

    fn render_settings_sync_data(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let (device_name, unresolved, ws_count, ql_count) = self
            .runtime
            .config
            .lock()
            .ok()
            .map(|cfg| {
                (
                    cfg.device.device_name.clone(),
                    cfg.unresolved_workspace_infos(),
                    cfg.shared.workspaces.len(),
                    cfg.shared.quicklinks.len(),
                )
            })
            .unwrap_or_else(|| ("本机".into(), Vec::new(), 0, 0));

        let chain_meta = self.runtime.config_sync.current_chain_meta();
        let snapshots = self.runtime.config_sync.list_snapshots();
        let device_name_for_chain = device_name.clone();
        let chain_card = if let Some(meta) = chain_meta {
            self.render_grouped_card(vec![
                self.render_setting_row(
                    format!("已连接 {} 台设备", meta.members.len()),
                    "",
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(self.render_button(
                            "btn-chain-copy-phrase",
                            "复制配对短语",
                            ButtonTone::Secondary,
                            |this, _, _, cx| match this.runtime.config_sync.export_join_phrase() {
                                Ok(phrase) => {
                                    this.runtime.clipboard.mark_self_copied(&phrase);
                                    let _ = this.runtime.platform.copy_text(&phrase);
                                    this.toast_success("已复制配对短语");
                                    cx.notify();
                                }
                                Err(e) => {
                                    this.status_hint = Some(e);
                                    cx.notify();
                                }
                            },
                            cx,
                        ))
                        .child(self.render_button(
                            "btn-chain-leave",
                            "退出",
                            ButtonTone::Danger,
                            |this, _, _, cx| {
                                let _ = this.runtime.config_sync.leave_chain();
                                this.toast_success("已退出同步");
                                cx.notify();
                            },
                            cx,
                        ))
                        .into_any_element(),
                ),
                self.render_setting_row(
                    format!("配置快照（{}/5）", snapshots.len()),
                    snapshots
                        .first()
                        .map(|s| s.reason.clone())
                        .unwrap_or_default(),
                    self.render_button(
                        "btn-sync-rollback",
                        "恢复上一版",
                        ButtonTone::Secondary,
                        |this, _, _, cx| {
                            match this.runtime.config_sync.rollback_latest() {
                                Ok(_info) => {
                                    if let Ok(reloaded) = nookim_kernel::ConfigService::load_or_create(
                                        &this.runtime.config_dir,
                                        this.runtime.platform.os_name(),
                                    ) && let Ok(mut cfg) = this.runtime.config.lock()
                                    {
                                        *cfg = reloaded;
                                    }
                                    this.toast_success("已恢复配置");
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
                "多设备同步未开启",
                "",
                self.render_button(
                    "btn-chain-create",
                    "开启同步",
                    ButtonTone::Primary,
                    move |this, _, _, cx| {
                        match this
                            .runtime
                            .config_sync
                            .create_new_chain(&device_name_for_chain)
                        {
                            Ok(_) => this.toast_success("已开启同步"),
                            Err(e) => this.status_hint = Some(e),
                        }
                        cx.notify();
                    },
                    cx,
                ),
            )])
        };

        let sync_enabled = self.is_module_active("builtin.config_sync");
        let mut col = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("同步与备份", ""));

        if sync_enabled {
            col = col
                .child(self.render_group_label("多设备同步"))
                .child(chain_card);
        }

        col = col
            .child(self.render_group_label("本地备份"))
            .child(self.render_grouped_card(vec![self.render_setting_row(
                format!("{device_name} · {}", self.runtime.platform.os_name()),
                format!("{ws_count} 个目录 · {ql_count} 个网址"),
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(self.render_button(
                        "btn-export-bundle",
                        "导出",
                        ButtonTone::Secondary,
                        |this, _, _, cx| this.export_config_bundle(cx),
                        cx,
                    ))
                    .child(self.render_button(
                        "btn-import-bundle",
                        "导入",
                        ButtonTone::Secondary,
                        |this, _, _, cx| this.import_config_bundle(cx),
                        cx,
                    ))
                    .into_any_element(),
            )]));

        if !unresolved.is_empty() {
            let rebind_rows: Vec<AnyElement> = unresolved
                .into_iter()
                .enumerate()
                .map(|(idx, info)| {
                    let ws_id = info.id.clone();
                    let action = if let Some(first_cand) = info.candidate_paths.first() {
                        let cand_btn = first_cand.to_string_lossy().to_string();
                        self.render_button(
                            ("btn-rebind-auto", idx),
                            "一键绑定",
                            ButtonTone::Secondary,
                            move |this, _, _, cx| {
                                this.rebind_workspace_local_path(
                                    ws_id.clone(),
                                    cand_btn.clone(),
                                    cx,
                                );
                            },
                            cx,
                        )
                    } else {
                        div()
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .child("待手动指定")
                            .into_any_element()
                    };
                    let subtitle = info
                        .candidate_paths
                        .first()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| "尚未绑定本机路径".into());
                    self.render_setting_row(info.label, subtitle, action)
                })
                .collect();
            col = col
                .child(self.render_group_label("待绑定目录"))
                .child(self.render_grouped_card(rebind_rows));
        }

        col.into_any_element()
    }

    fn render_settings_advanced(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let perm_report = self.runtime.platform.inspect_permissions();
        let perm_row = |idx: usize,
                        kind: PermissionKind,
                        title: &'static str,
                        desc: &'static str,
                        cx: &mut Context<Self>| {
            let state = perm_report.state_of(kind);
            let (state_label, need_action) = match state {
                PermissionState::Granted => ("已授权", false),
                PermissionState::NotRequired => ("无需授权", false),
                PermissionState::StaleSignature => ("需重新授权", true),
                PermissionState::Denied => ("未授权", true),
                PermissionState::Unknown => ("未知", true),
            };
            let ctrl = if need_action {
                self.render_button(
                    ("perm-go", idx),
                    "前往授权",
                    ButtonTone::Secondary,
                    move |this, _, _, cx| {
                        this.open_system_permission(kind, cx);
                    },
                    cx,
                )
            } else {
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.0))
                    .text_color(t.text_muted)
                    .child(
                        svg()
                            .path("icons/check.svg")
                            .size(px(13.0))
                            .text_color(t.signal_ok),
                    )
                    .child(state_label)
                    .into_any_element()
            };
            self.render_setting_row(title, desc, ctrl)
        };

        let cfg_dir_str = self.runtime.config_dir.to_string_lossy().to_string();
        let schema_dir_str = self
            .runtime
            .config_dir
            .join("schema")
            .to_string_lossy()
            .to_string();
        let schema_copy = schema_dir_str.clone();
        let custom_theme_count = self
            .theme_registry
            .entries()
            .iter()
            .filter(|e| e.is_custom)
            .count();

        let optional_mods: Vec<_> = self
            .modules
            .iter()
            .filter(|m| !m.manifest.core_locked && m.state != ModuleState::UnsupportedOs)
            .collect();
        let mut mod_grid = Vec::new();
        for (pair_idx, pair) in optional_mods.chunks(2).enumerate() {
            let mut row = div().flex().gap(px(8.0));
            for (sub, snap) in pair.iter().enumerate() {
                let id = snap.manifest.id;
                let active = snap.state == ModuleState::Active;
                let icon_path = resolve_icon_path(snap.manifest.icon);
                row = row.child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .px(px(12.0))
                        .py(px(9.0))
                        .rounded(px(8.0))
                        .bg(t.elevated_bg)
                        .border_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .child(
                                    svg()
                                        .path(icon_path)
                                        .size(px(14.0))
                                        .flex_shrink_0()
                                        .text_color(if active {
                                            t.accent_metallic
                                        } else {
                                            t.text_muted
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(t.text_primary)
                                        .whitespace_nowrap()
                                        .child(snap.manifest.name),
                                ),
                        )
                        .child(self.render_toggle_switch(
                            ("sw-mod-grid", pair_idx * 2 + sub),
                            active,
                            move |this, _, window, cx| this.toggle_module(id, window, cx),
                            cx,
                        )),
                );
            }
            if pair.len() == 1 {
                row = row.child(div().flex_1());
            }
            mod_grid.push(row);
        }

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(self.render_page_header("高级与配置", ""))
            .child(self.render_group_label("功能模块"))
            .child(div().flex().flex_col().gap(px(6.0)).children(mod_grid))
            .child(self.render_group_label("配置文件与主题"))
            .child(self.render_grouped_card(vec![
                self.render_setting_row(
                    "配置目录",
                    cfg_dir_str,
                    self.render_button(
                        "btn-open-cfg-dir",
                        "打开",
                        ButtonTone::Secondary,
                        |this, _, _, cx| this.open_config_directory(cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    "重载配置与主题",
                    if custom_theme_count > 0 {
                        format!("已加载 {custom_theme_count} 套自定义主题")
                    } else {
                        String::new()
                    },
                    self.render_button(
                        "btn-reload-cfg-adv",
                        "立即重载",
                        ButtonTone::Secondary,
                        |this, _, window, cx| this.reload_config_and_themes(true, window, cx),
                        cx,
                    ),
                ),
                self.render_setting_row(
                    "JSON Schema 目录",
                    schema_dir_str,
                    self.render_button(
                        "btn-copy-schema-dir",
                        "复制路径",
                        ButtonTone::Secondary,
                        move |this, _, _, cx| {
                            this.runtime.clipboard.mark_self_copied(&schema_copy);
                            let _ = this.runtime.platform.copy_text(&schema_copy);
                            this.toast_success("已复制路径");
                            cx.notify();
                        },
                        cx,
                    ),
                ),
            ]))
            .child(self.render_group_label("系统权限"))
            .child(self.render_grouped_card(vec![
                perm_row(
                    0,
                    PermissionKind::Accessibility,
                    "辅助功能",
                    "窗口分屏与自动粘贴",
                    cx,
                ),
                perm_row(
                    1,
                    PermissionKind::ScreenRecording,
                    "屏幕录制",
                    "框选截图与取色",
                    cx,
                ),
            ]))
            .into_any_element()
    }

    fn render_lexicon_direct_input_content(
        &self,
        field: LexiconDirectField,
        value: &str,
        placeholder: &'static str,
        masked: bool,
    ) -> AnyElement {
        let t = self.theme;
        let active = self.active_lexicon_field == Some(field);
        let select_all = active && self.lexicon_input_select_all;
        if value.is_empty() {
            div()
                .flex()
                .items_center()
                .gap(px(2.0))
                .when(active, |el| {
                    el.child(
                        div()
                            .text_size(px(12.0))
                            .text_color(t.accent_metallic)
                            .child("▎"),
                    )
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.text_muted)
                        .whitespace_nowrap()
                        .child(placeholder),
                )
                .into_any_element()
        } else if masked {
            let dots = "•".repeat(value.chars().count().clamp(1, 36));
            div()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(t.text_primary)
                .whitespace_nowrap()
                .child(
                    div()
                        .when(select_all, |el| {
                            el.bg(t.selected_bg).rounded(px(3.0)).px(px(2.0))
                        })
                        .child(dots),
                )
                .when(active && !select_all, |el| {
                    el.child(div().text_color(t.accent_metallic).child("▎"))
                })
                .into_any_element()
        } else if active && let Some(r) = &self.settings_draft_marked_range {
            let s = clamp_char_boundary(value, r.start);
            let e = clamp_char_boundary(value, r.end).max(s);
            div()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(t.text_primary)
                .whitespace_nowrap()
                .child(value[..s].to_string())
                .child(
                    div()
                        .border_b_1()
                        .border_color(t.accent_metallic)
                        .text_color(t.accent_metallic)
                        .child(value[s..e].to_string()),
                )
                .child(value[e..].to_string())
                .child(div().text_color(t.accent_metallic).child("▎"))
                .into_any_element()
        } else {
            div()
                .flex()
                .items_center()
                .text_size(px(12.0))
                .text_color(t.text_primary)
                .whitespace_nowrap()
                .child(
                    div()
                        .when(select_all, |el| {
                            el.bg(t.selected_bg).rounded(px(3.0)).px(px(2.0))
                        })
                        .child(value.to_string()),
                )
                .when(active && !select_all, |el| {
                    el.child(div().text_color(t.accent_metallic).child("▎"))
                })
                .into_any_element()
        }
    }

    fn render_settings_lexicon(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = self.theme;
        let provider = self.lexicon_active_provider();
        let key_src = self.cached_lexicon_key_source;
        let (familiar, catalog, enabled_models, default_model) = self
            .runtime
            .config
            .lock()
            .map(|cfg| {
                let entry = cfg.shared.lexicon_provider_models.get(provider.as_str());
                (
                    cfg.shared.lexicon_familiar_domains.clone(),
                    effective_provider_catalog(provider, entry),
                    effective_provider_enabled_models(provider, entry),
                    effective_provider_default_model(provider, entry),
                )
            })
            .unwrap_or_else(|_| {
                (
                    String::new(),
                    effective_provider_catalog(provider, None),
                    effective_provider_enabled_models(provider, None),
                    effective_provider_default_model(provider, None),
                )
            });

        let header_row = div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(self.render_page_header("术语簿", ""))
            .child(self.render_segmented(
                "seg-lex-sub",
                &[
                    (LexiconSubTab::Service, "服务配置"),
                    (LexiconSubTab::ProfileLibrary, "画像与词库"),
                ],
                self.lexicon_sub_tab,
                |this, sub, cx| {
                    if this.lexicon_sub_tab != sub {
                        this.lexicon_sub_tab = sub;
                        this.clear_settings_draft();
                        cx.notify();
                    }
                },
                cx,
            ));

        let body = match self.lexicon_sub_tab {
            LexiconSubTab::Service => {
                let key_placeholder = if key_src == Some(GeminiKeySource::EnvVar)
                    && self.lexicon_api_key_input.is_empty()
                {
                    "使用环境变量，输入可覆盖"
                } else {
                    "输入或粘贴 API Key"
                };

                let api_key_active = self.active_lexicon_field == Some(LexiconDirectField::ApiKey);
                let api_key_has_text = !self.lexicon_api_key_input.is_empty();
                let api_key_row = div()
                    .px(px(14.0))
                    .py(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(t.text_primary)
                            .child("API Key"),
                    )
                    .child(
                        div()
                            .id("lex-direct-apikey")
                            .w_full()
                            .h(px(34.0))
                            .px(px(10.0))
                            .rounded(px(7.0))
                            .bg(t.window_bg)
                            .border_1()
                            .border_color(if api_key_active {
                                t.accent_metallic
                            } else {
                                t.hairline
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_text()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings_inline_draft = None;
                                this.active_lexicon_field = Some(LexiconDirectField::ApiKey);
                                this.lexicon_input_select_all = false;
                                this.settings_draft_marked_range = None;
                                window.focus(&this.focus_handle, cx);
                                window.notify_text_input_changed(&this.focus_handle);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .child(self.render_lexicon_direct_input_content(
                                        LexiconDirectField::ApiKey,
                                        &self.lexicon_api_key_input,
                                        key_placeholder,
                                        !self.settings_draft_reveal_secret,
                                    )),
                            )
                            .when(api_key_has_text, |el| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .child(
                                            div()
                                                .id("lex-apikey-reveal")
                                                .h(px(22.0))
                                                .px(px(6.0))
                                                .rounded(px(4.0))
                                                .flex()
                                                .items_center()
                                                .text_size(px(10.5))
                                                .text_color(t.text_muted)
                                                .cursor_pointer()
                                                .hover(|s| {
                                                    s.bg(t.selected_bg)
                                                        .text_color(t.text_primary)
                                                })
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.settings_draft_reveal_secret =
                                                        !this.settings_draft_reveal_secret;
                                                    window.focus(&this.focus_handle, cx);
                                                    cx.notify();
                                                }))
                                                .child(if self.settings_draft_reveal_secret {
                                                    "隐藏"
                                                } else {
                                                    "显示"
                                                }),
                                        )
                                        .child(
                                            div()
                                                .id("lex-apikey-clear")
                                                .w(px(22.0))
                                                .h(px(22.0))
                                                .rounded(px(4.0))
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .cursor_pointer()
                                                .hover(|s| s.bg(t.selected_bg))
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.lexicon_api_key_input.clear();
                                                    this.lexicon_input_select_all = false;
                                                    this.settings_draft_marked_range = None;
                                                    this.settings_draft_reveal_secret = false;
                                                    this.persist_lexicon_api_key_input();
                                                    window.notify_text_input_changed(
                                                        &this.focus_handle,
                                                    );
                                                    cx.notify();
                                                }))
                                                .child(
                                                    svg()
                                                        .path("icons/x.svg")
                                                        .size(px(11.0))
                                                        .text_color(t.text_muted),
                                                ),
                                        ),
                                )
                            }),
                    )
                    .into_any_element();

                let mut service_rows = vec![self.render_setting_row(
                    "供应商",
                    "",
                    self.render_segmented(
                        "seg-lex-provider",
                        &[
                            (LexiconProvider::Gemini, "Gemini"),
                            (LexiconProvider::DeepSeek, "DeepSeek"),
                            (LexiconProvider::Custom, "自定义"),
                        ],
                        provider,
                        |this, p, cx| this.set_lexicon_provider(p, cx),
                        cx,
                    ),
                )];

                if provider == LexiconProvider::Custom {
                    let base_url_active =
                        self.active_lexicon_field == Some(LexiconDirectField::BaseUrl);
                    let base_url_has_text = !self.lexicon_base_url_input.is_empty();
                    let base_url_row = div()
                        .px(px(14.0))
                        .py(px(10.0))
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.text_primary)
                                .child("接口地址"),
                        )
                        .child(
                            div()
                                .id("lex-direct-baseurl")
                                .w_full()
                                .h(px(34.0))
                                .px(px(10.0))
                                .rounded(px(7.0))
                                .bg(t.window_bg)
                                .border_1()
                                .border_color(if base_url_active {
                                    t.accent_metallic
                                } else {
                                    t.hairline
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .cursor_text()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.settings_inline_draft = None;
                                    this.active_lexicon_field = Some(LexiconDirectField::BaseUrl);
                                    this.lexicon_input_select_all = false;
                                    this.settings_draft_marked_range = None;
                                    window.focus(&this.focus_handle, cx);
                                    window.notify_text_input_changed(&this.focus_handle);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .overflow_hidden()
                                        .child(self.render_lexicon_direct_input_content(
                                            LexiconDirectField::BaseUrl,
                                            &self.lexicon_base_url_input,
                                            "https://api.openai.com/v1",
                                            false,
                                        )),
                                )
                                .when(base_url_has_text, |el| {
                                    el.child(
                                        div()
                                            .id("lex-baseurl-clear")
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .flex_shrink_0()
                                            .rounded(px(4.0))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(t.selected_bg))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.lexicon_base_url_input.clear();
                                                this.lexicon_input_select_all = false;
                                                this.settings_draft_marked_range = None;
                                                this.persist_lexicon_base_url_input();
                                                window.notify_text_input_changed(
                                                    &this.focus_handle,
                                                );
                                                cx.notify();
                                            }))
                                            .child(
                                                svg()
                                                    .path("icons/x.svg")
                                                    .size(px(11.0))
                                                    .text_color(t.text_muted),
                                            ),
                                    )
                                }),
                        )
                        .into_any_element();
                    service_rows.push(base_url_row);
                }

                service_rows.push(api_key_row);

                let enabled_count = catalog
                    .iter()
                    .filter(|m| enabled_models.iter().any(|e| e == *m))
                    .count();
                let count_label = if catalog.is_empty() {
                    String::new()
                } else {
                    format!("显示 {enabled_count} / {}", catalog.len())
                };

                let fetching = self.lexicon_models_fetching;
                let fetch_note = self.lexicon_models_fetch_note.clone();
                let models_header = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(self.render_group_label("模型列表"))
                            .when(!count_label.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .whitespace_nowrap()
                                        .child(count_label),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w(px(0.0))
                            .when_some(fetch_note, |el, note| {
                                el.child(
                                    div()
                                        .max_w(px(180.0))
                                        .overflow_hidden()
                                        .text_size(px(10.5))
                                        .text_color(t.text_muted)
                                        .whitespace_nowrap()
                                        .child(note),
                                )
                            })
                            .child(
                                div()
                                    .id("btn-lex-refresh-models")
                                    .h(px(24.0))
                                    .px(px(9.0))
                                    .flex_shrink_0()
                                    .rounded(px(6.0))
                                    .bg(t.keycap_bg)
                                    .border_1()
                                    .border_color(t.keycap_border)
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .text_color(if fetching {
                                        t.text_muted
                                    } else {
                                        t.text_primary
                                    })
                                    .whitespace_nowrap()
                                    .when(!fetching, |el| el.cursor_pointer())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.lexicon_models_fetching {
                                            this.refresh_lexicon_models_from_provider(cx);
                                        }
                                    }))
                                    .child(if fetching { "拉取中…" } else { "刷新列表" }),
                            ),
                    );

                let mut model_rows: Vec<AnyElement> = if catalog.is_empty() {
                    vec![
                        div()
                            .px(px(14.0))
                            .py(px(14.0))
                            .text_size(px(11.5))
                            .text_color(t.text_muted)
                            .child("点击右上角刷新列表，或在下方手动添加模型")
                            .into_any_element(),
                    ]
                } else {
                    catalog
                        .iter()
                        .enumerate()
                        .map(|(idx, m)| {
                            let is_def = m == &default_model;
                            let is_enabled = enabled_models.iter().any(|e| e == m);
                            let m_def = m.clone();
                            let m_toggle = m.clone();
                            div()
                                .px(px(14.0))
                                .py(px(8.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .id(("lex-model-def", idx))
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.set_lexicon_default_model(&m_def, cx);
                                        }))
                                        .child(if is_def {
                                            svg()
                                                .path("icons/check.svg")
                                                .size(px(13.0))
                                                .flex_shrink_0()
                                                .text_color(t.accent_metallic)
                                                .into_any_element()
                                        } else {
                                            div()
                                                .w(px(13.0))
                                                .h(px(13.0))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    div()
                                                        .w(px(9.0))
                                                        .h(px(9.0))
                                                        .rounded_full()
                                                        .border_1()
                                                        .border_color(t.hairline),
                                                )
                                                .into_any_element()
                                        })
                                        .child(
                                            div()
                                                .min_w(px(0.0))
                                                .overflow_hidden()
                                                .text_size(px(12.0))
                                                .text_color(if is_enabled {
                                                    t.text_primary
                                                } else {
                                                    t.text_muted
                                                })
                                                .whitespace_nowrap()
                                                .child(m.clone()),
                                        )
                                        .when(is_def, |el| {
                                            el.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(5.0))
                                                    .py(px(1.0))
                                                    .rounded(px(4.0))
                                                    .bg(t.selected_bg)
                                                    .text_size(px(10.0))
                                                    .text_color(t.accent_metallic)
                                                    .whitespace_nowrap()
                                                    .child("默认"),
                                            )
                                        }),
                                )
                                .child(self.render_toggle_switch(
                                    ("sw-lex-model", idx),
                                    is_enabled,
                                    move |this, _, _, cx| {
                                        this.toggle_lexicon_model_enabled(&m_toggle, cx);
                                    },
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .collect()
                };

                let add_active = self.active_lexicon_field == Some(LexiconDirectField::AddModel);
                let add_has_text = !self.lexicon_add_model_input.is_empty();
                let add_model_row = div()
                    .px(px(14.0))
                    .py(px(8.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("lex-direct-add-model")
                            .flex_1()
                            .min_w(px(0.0))
                            .h(px(30.0))
                            .px(px(9.0))
                            .rounded(px(6.0))
                            .bg(t.window_bg)
                            .border_1()
                            .border_color(if add_active {
                                t.accent_metallic
                            } else {
                                t.hairline
                            })
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .cursor_text()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.settings_inline_draft = None;
                                this.active_lexicon_field = Some(LexiconDirectField::AddModel);
                                this.lexicon_input_select_all = false;
                                this.settings_draft_marked_range = None;
                                window.focus(&this.focus_handle, cx);
                                window.notify_text_input_changed(&this.focus_handle);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .overflow_hidden()
                                    .child(self.render_lexicon_direct_input_content(
                                        LexiconDirectField::AddModel,
                                        &self.lexicon_add_model_input,
                                        "输入模型 ID 回车添加，如 gemini-4-hydrogen",
                                        false,
                                    )),
                            )
                            .when(add_has_text, |el| {
                                el.child(
                                    div()
                                        .id("lex-add-model-clear")
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .flex_shrink_0()
                                        .rounded(px(4.0))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(t.selected_bg))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.lexicon_add_model_input.clear();
                                            this.lexicon_input_select_all = false;
                                            this.settings_draft_marked_range = None;
                                            window.notify_text_input_changed(&this.focus_handle);
                                            cx.notify();
                                        }))
                                        .child(
                                            svg()
                                                .path("icons/x.svg")
                                                .size(px(11.0))
                                                .text_color(t.text_muted),
                                        ),
                                )
                            }),
                    )
                    .child(self.render_button(
                        "btn-lex-add-model",
                        "添加",
                        ButtonTone::Secondary,
                        |this, _, window, cx| {
                            this.add_lexicon_model_to_active_provider(cx);
                            window.notify_text_input_changed(&this.focus_handle);
                        },
                        cx,
                    ))
                    .into_any_element();
                model_rows.push(add_model_row);

                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(self.render_group_label("模型服务"))
                    .child(self.render_grouped_card(service_rows))
                    .child(models_header)
                    .child(self.render_grouped_card(model_rows))
                    .into_any_element()
            }
            LexiconSubTab::ProfileLibrary => {
                let familiar_for_btn = familiar.clone();
                let familiar_row = div()
                    .flex()
                    .flex_col()
                    .child(self.render_setting_row(
                        "熟悉领域",
                        familiar,
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(self.render_button(
                                "btn-lex-fam-edit",
                                "编辑",
                                ButtonTone::Secondary,
                                move |this, _, window, cx| {
                                    this.clear_settings_draft();
                                    this.settings_inline_draft = Some(SettingsInlineDraft {
                                        kind: SettingsDraftKind::LexiconFamiliarDomains,
                                        value: familiar_for_btn.clone(),
                                    });
                                    window.focus(&this.focus_handle, cx);
                                    window.notify_text_input_changed(&this.focus_handle);
                                    cx.notify();
                                },
                                cx,
                            ))
                            .child(self.render_button(
                                "btn-lex-fam-reset",
                                "默认",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.reset_lexicon_familiar_domains(cx),
                                cx,
                            ))
                            .into_any_element(),
                    ))
                    .when_some(
                        self.render_inline_draft_box(
                            SettingsDraftKind::LexiconFamiliarDomains,
                            "输入熟悉领域（如 UI设计、独立开发）后回车保存",
                            cx,
                        ),
                        |el, box_el| el.child(div().px(px(10.0)).pb(px(10.0)).child(box_el)),
                    )
                    .into_any_element();

                let card_count = self.runtime.lexicon.count();
                let watch_count = self.runtime.lexicon.watchlist_count();

                div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(self.render_group_label("熟区画像"))
                    .child(self.render_grouped_card(vec![familiar_row]))
                    .child(self.render_group_label("词库数据"))
                    .child(self.render_grouped_card(vec![self.render_setting_row(
                        format!("已沉淀 {card_count} 条 · 待查 {watch_count} 项"),
                        "导出或导入本地词库文件",
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(self.render_button(
                                "btn-lex-exp-json",
                                "导出 JSON",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.export_lexicon_json(cx),
                                cx,
                            ))
                            .child(self.render_button(
                                "btn-lex-imp-json",
                                "导入 JSON",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.import_lexicon_json(cx),
                                cx,
                            ))
                            .child(self.render_button(
                                "btn-lex-exp-md",
                                "导出 MD",
                                ButtonTone::Secondary,
                                |this, _, _, cx| this.export_lexicon_markdown(cx),
                                cx,
                            ))
                            .into_any_element(),
                    )]))
                    .into_any_element()
            }
        };

        div()
            .w_full()
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(header_row)
            .child(body)
            .into_any_element()
    }
}
