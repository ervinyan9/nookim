use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use gpui::{
    AnimationExt, App, AppContext, Bounds, Context, ElementInputHandler, EntityInputHandler,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, ObjectFit, ParentElement, Pixels,
    Point, Render, SharedString, StatefulInteractiveElement, Styled, StyledImage, Subscription,
    UTF16Selection, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowKind, WindowOptions, canvas, div, img, prelude::FluentBuilder, px, size, svg,
};
use mod_clipboard::ClipboardHandle;
use mod_clipboard::smart::{
    ClipboardKind, format_json_compact, format_json_pretty, parse_and_convert_color,
    parse_unix_timestamp,
};
use mod_clipboard::store::ClipboardRecord;
use mod_config_sync::ConfigSyncHandle;
use mod_launcher::{LauncherHandle, QuicklinkItem, WorkspaceItem};
use mod_model_hub::{ModelAssetId, ModelHubHandle, ModelMirror};
use mod_ocr_translate::OcrTranslateHandle;
use mod_peer_link::PeerLinkHandle;
use mod_scratchpad::ScratchpadHandle;
use mod_snippets::{SnippetItem, SnippetsHandle};
use mod_ssh::SshHandle;
use mod_stash::{StashHandle, StashItem, StashKind};
use mod_window_mgr::{WindowMgrHandle, WindowSnapAction};
use nookim_kernel::{
    ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_SCREENSHOT_CAPTURE, ActionRegistry,
    ConfigService, HotkeyRegistry, LogicalWorkspace, ModuleSnapshot, ModuleState, ModuleSupervisor,
    Quicklink,
};
use nookim_platform::{
    FrontmostWindowSnapshot, KeymapHostHandle, KeymapRuntimeState, PlatformDaemonHandle,
    PlatformEvent, PlatformHal, capture_active_monitor, configure_floating_window,
    fetch_local_temp_short, hide_native_window, is_autostart_enabled, local_clock_label,
    resize_floating_window, set_autostart_enabled, show_and_focus_native_window,
};
use nookim_sdk::{
    ActionOutcome, HotkeyModifier, HotkeySpec, Payload, QueryHit, RowSignal, TrayState,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::assets::{NookimAssets, resolve_icon_path};
use crate::capture_overlay::open_capture_overlay;
use crate::motion::NookimMotion;
use crate::ocr_translate_view::{OcrTranslateViewState, drain_shell_image_requests};
use crate::snippets_view::SnippetEditorDraft;
use crate::theme::{NookimTheme, ThemeMode};

const WINDOW_WIDTH: f32 = 680.0;
const COLLAPSED_HEIGHT: f32 = 54.0;
/// Windows 透明画布预留 8px 纵向动效余量；macOS 原生 NSPanel 自带圆角与阴影框，必须严丝合缝零余量。
const HWND_MOTION_MARGIN: f32 = if cfg!(target_os = "macos") { 0.0 } else { 8.0 };
const FOOTER_HEIGHT: f32 = 36.0;
const ROW_STEP_HEIGHT: f32 = 40.0;
const STAGE_PADDING_Y: f32 = 16.0;
const SETTINGS_HEIGHT: f32 = 440.0;
const CLIPBOARD_HEIGHT: f32 = 420.0;
const SCRATCHPAD_HEIGHT: f32 = 460.0;
const SNIPPETS_HEIGHT: f32 = 420.0;
const STASH_HEIGHT: f32 = 420.0;
const OCR_TRANSLATE_HEIGHT: f32 = 450.0;
const PEER_LINK_HEIGHT: f32 = 440.0;

pub struct ShellRuntime {
    pub supervisor: Arc<Mutex<ModuleSupervisor>>,
    pub config: Arc<Mutex<ConfigService>>,
    pub actions: Arc<Mutex<ActionRegistry>>,
    pub hotkeys: Arc<Mutex<HotkeyRegistry>>,
    pub platform: Arc<dyn PlatformHal>,
    pub daemon: Arc<PlatformDaemonHandle>,
    pub launcher: LauncherHandle,
    pub clipboard: ClipboardHandle,
    pub window_mgr: WindowMgrHandle,
    pub ssh: SshHandle,
    pub scratchpad: ScratchpadHandle,
    pub snippets: SnippetsHandle,
    pub stash: StashHandle,
    pub model_hub: ModelHubHandle,
    pub ocr_translate: OcrTranslateHandle,
    pub peer_link: PeerLinkHandle,
    pub config_sync: ConfigSyncHandle,
    pub keymap: Arc<KeymapHostHandle>,
    pub config_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ActiveView {
    Launcher,
    Clipboard,
    Scratchpad,
    Snippets,
    Stash,
    OcrTranslate,
    PeerLink,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SettingsTab {
    General,
    Hotkeys,
    #[cfg_attr(not(target_os = "windows"), allow(dead_code))]
    MacKeymap,
    Clipboard,
    LocalAi,
    Catalog,
    Sync,
    Modules,
}

impl SettingsTab {
    pub(crate) fn visible_tabs() -> &'static [Self] {
        #[cfg(target_os = "windows")]
        {
            &[
                Self::General,
                Self::Hotkeys,
                Self::MacKeymap,
                Self::Clipboard,
                Self::LocalAi,
                Self::Catalog,
                Self::Sync,
                Self::Modules,
            ]
        }
        #[cfg(not(target_os = "windows"))]
        {
            &[
                Self::General,
                Self::Hotkeys,
                Self::Clipboard,
                Self::LocalAi,
                Self::Catalog,
                Self::Sync,
                Self::Modules,
            ]
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::General => "通用",
            Self::Hotkeys => "快捷键",
            Self::MacKeymap => "Mac 键位",
            Self::Clipboard => "剪贴板",
            Self::LocalAi => "本地 AI",
            Self::Catalog => "目录与网址",
            Self::Sync => "设备与同步",
            Self::Modules => "模块与诊断",
        }
    }

    pub(crate) fn icon_path(self) -> &'static str {
        match self {
            Self::General => "icons/settings.svg",
            Self::Hotkeys => "icons/command.svg",
            Self::MacKeymap => "icons/keyboard.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::LocalAi => "icons/sparkles.svg",
            Self::Catalog => "icons/folder.svg",
            Self::Sync => "icons/laptop.svg",
            Self::Modules => "icons/sliders.svg",
        }
    }
}

#[derive(Debug, Clone)]
enum PopoverActionKind {
    ModuleAction { module_id: String, action_id: String },
    CopyTitle,
    ClipAutoPaste,
    ClipCopyOnly,
    ClipTogglePin,
    ClipJsonPretty,
    ClipJsonCompact,
    ClipTimestampCopy,
    ClipColorConvert,
    ClipOpenUrl,
    ClipPinImage,
    ClipRevealImage,
    ClipDelete,
    ClipClearUnpinned,
    OpenClipboard,
    ToggleSettings,
    ToggleBlur,
    ToggleTheme,
}

#[derive(Debug, Clone)]
struct PopoverAction {
    kind: PopoverActionKind,
    icon_path: &'static str,
    label: String,
    hint: &'static str,
}

pub struct NookimWindow {
    pub(crate) runtime: Arc<ShellRuntime>,
    focus_handle: FocusHandle,
    pub(crate) theme: NookimTheme,
    pub(crate) active_view: ActiveView,
    pub(crate) settings_tab: SettingsTab,
    pub(crate) recording_action_id: Option<String>,
    manually_expanded: bool,
    pub(crate) empty_subview_return_presses: u8,
    pub(crate) query: String,
    marked_range: Option<Range<usize>>,
    input_bounds: Bounds<Pixels>,
    hits: Vec<QueryHit>,
    pub(crate) clipboard_records: Vec<ClipboardRecord>,
    pub(crate) clipboard_selected: usize,
    pub(crate) scratchpad_error: Option<String>,
    pub(crate) snippet_items: Vec<SnippetItem>,
    pub(crate) snippet_selected: usize,
    pub(crate) snippet_draft: Option<SnippetEditorDraft>,
    pub(crate) stash_items: Vec<StashItem>,
    pub(crate) stash_selected: usize,
    pub(crate) ocr_state: OcrTranslateViewState,
    pub(crate) modules: Vec<ModuleSnapshot>,
    selected: usize,
    action_menu_open: bool,
    action_menu_index: usize,
    pub(crate) blur_to_hide: bool,
    pub(crate) autostart_enabled: bool,
    is_visible: bool,
    is_hiding: bool,
    show_epoch: u64,
    hide_epoch: u64,
    popover_epoch: u64,
    pub(crate) stage_epoch: u64,
    shrink_generation: u64,
    last_catalog_version: u64,
    last_clipboard_version: u64,
    last_keymap_version: u64,
    last_hwnd_height: f32,
    last_shown_at: Instant,
    ambient_clock: String,
    ambient_temp: Arc<Mutex<Option<String>>>,
    last_clock_tick: Instant,
    pub(crate) raw_window_id: Option<isize>,
    previous_frontmost: Option<FrontmostWindowSnapshot>,
    pub(crate) status_hint: Option<String>,
    _activation_sub: Option<Subscription>,
}

impl NookimWindow {
    pub fn new(
        runtime: Arc<ShellRuntime>,
        focus_handle: FocusHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let raw_window_id = extract_raw_window_id(window);
        if let Some(id) = raw_window_id {
            configure_floating_window(id);
            show_and_focus_native_window(id, true);
        }

        let (theme, blur_to_hide) = runtime
            .config
            .lock()
            .map(|cfg| {
                let theme = if cfg.shared.theme == "anodized_silver" {
                    NookimTheme::anodized_silver()
                } else {
                    NookimTheme::smoked_titanium()
                };
                (theme, cfg.shared.blur_to_hide)
            })
            .unwrap_or((NookimTheme::smoked_titanium(), true));

        let initial_hint = runtime.daemon.hotkey_status().conflict_note;
        let autostart_enabled = is_autostart_enabled();

        let activation_sub = cx.observe_window_activation(window, |this, window, cx| {
            if this.blur_to_hide
                && this.is_visible
                && !this.is_hiding
                && this.recording_action_id.is_none()
                && !window.is_window_active()
                && this.last_shown_at.elapsed() > Duration::from_millis(240)
            {
                this.hide_window(false, window, cx);
            }
        });

        let initial_catalog_version = runtime.launcher.catalog_version();
        let initial_clipboard_version = runtime.clipboard.version();
        let initial_keymap_version = runtime.keymap.version();

        let ambient_temp: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        {
            let temp_slot = ambient_temp.clone();
            let _ = std::thread::Builder::new()
                .name("nookim-ambient-weather".into())
                .spawn(move || {
                    loop {
                        if let Some(temp) = fetch_local_temp_short()
                            && let Ok(mut guard) = temp_slot.lock()
                        {
                            *guard = Some(temp);
                        }
                        std::thread::sleep(Duration::from_secs(1800));
                    }
                });
        }

        let initial_frontmost = runtime.platform.snapshot_frontmost_window();

        let mut this = Self {
            runtime,
            focus_handle,
            theme,
            active_view: ActiveView::Launcher,
            settings_tab: SettingsTab::General,
            recording_action_id: None,
            manually_expanded: false,
            empty_subview_return_presses: 0,
            query: String::new(),
            marked_range: None,
            input_bounds: Bounds::default(),
            hits: Vec::new(),
            clipboard_records: Vec::new(),
            clipboard_selected: 0,
            scratchpad_error: None,
            snippet_items: Vec::new(),
            snippet_selected: 0,
            snippet_draft: None,
            stash_items: Vec::new(),
            stash_selected: 0,
            ocr_state: OcrTranslateViewState::default(),
            modules: Vec::new(),
            selected: 0,
            action_menu_open: false,
            action_menu_index: 0,
            blur_to_hide,
            autostart_enabled,
            is_visible: true,
            is_hiding: false,
            show_epoch: 1,
            hide_epoch: 0,
            popover_epoch: 0,
            stage_epoch: 1,
            shrink_generation: 0,
            last_catalog_version: initial_catalog_version,
            last_clipboard_version: initial_clipboard_version,
            last_keymap_version: initial_keymap_version,
            last_hwnd_height: COLLAPSED_HEIGHT + HWND_MOTION_MARGIN,
            last_shown_at: Instant::now(),
            ambient_clock: local_clock_label(),
            ambient_temp,
            last_clock_tick: Instant::now(),
            raw_window_id,
            previous_frontmost: Some(initial_frontmost),
            status_hint: initial_hint,
            _activation_sub: Some(activation_sub),
        };
        this.refresh();
        this.sync_window_height(window, cx);

        cx.spawn_in(window, async move |weak_view, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                let keep_going = weak_view.update_in(cx, |this, window, cx| {
                    while let Some(event) = this.runtime.daemon.try_recv() {
                        this.handle_platform_event(event, window, cx);
                    }
                    let img_reqs = drain_shell_image_requests();
                    if let Some(req) = img_reqs.into_iter().last() {
                        let was_hidden = !this.is_visible;
                        this.switch_view(ActiveView::OcrTranslate, window, cx);
                        this.show_window(was_hidden, window, cx);
                        this.run_ocr_on_png(req.png_bytes, req.auto_translate, cx);
                    }
                    let ver = this.runtime.launcher.catalog_version();
                    if ver != this.last_catalog_version {
                        this.last_catalog_version = ver;
                        this.refresh();
                        this.sync_window_height(window, cx);
                        cx.notify();
                    }
                    let clip_ver = this.runtime.clipboard.version();
                    if clip_ver != this.last_clipboard_version {
                        this.last_clipboard_version = clip_ver;
                        this.refresh();
                        this.sync_window_height(window, cx);
                        cx.notify();
                    }
                    let km_ver = this.runtime.keymap.version();
                    if km_ver != this.last_keymap_version {
                        this.last_keymap_version = km_ver;
                        if let Ok(hotkeys) = this.runtime.hotkeys.lock() {
                            this.sync_tray_indicator(&hotkeys);
                        }
                        cx.notify();
                    }
                    if this.last_clock_tick.elapsed() >= Duration::from_secs(10) {
                        this.last_clock_tick = Instant::now();
                        let next_clock = local_clock_label();
                        if next_clock != this.ambient_clock {
                            this.ambient_clock = next_clock;
                            cx.notify();
                        }
                    }
                });
                if keep_going.is_err() {
                    break;
                }
            }
        })
        .detach();

        this
    }

    fn is_expanded(&self) -> bool {
        self.active_view != ActiveView::Launcher
            || self.action_menu_open
            || self.manually_expanded
            || !self.query.is_empty()
    }

    fn desired_window_height(&self) -> f32 {
        if !self.is_expanded() {
            return COLLAPSED_HEIGHT;
        }
        match self.active_view {
            ActiveView::Settings => SETTINGS_HEIGHT,
            ActiveView::Clipboard => CLIPBOARD_HEIGHT,
            ActiveView::Scratchpad => SCRATCHPAD_HEIGHT,
            ActiveView::Snippets => SNIPPETS_HEIGHT,
            ActiveView::Stash => STASH_HEIGHT,
            ActiveView::OcrTranslate => OCR_TRANSLATE_HEIGHT,
            ActiveView::PeerLink => PEER_LINK_HEIGHT,
            ActiveView::Launcher => {
                let visible_rows = self.hits.len().clamp(1, 7) as f32;
                let base = COLLAPSED_HEIGHT
                    + STAGE_PADDING_Y
                    + visible_rows * ROW_STEP_HEIGHT
                    + FOOTER_HEIGHT;
                if self.action_menu_open {
                    let action_count = self.current_popover_actions().len().max(1) as f32;
                    let popover_needed = 42.0 + 10.0 + action_count * 34.0 + 12.0;
                    base.max(popover_needed).min(560.0)
                } else {
                    base
                }
            }
        }
    }

    pub(crate) fn sync_window_height(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target_hwnd = self.desired_window_height() + HWND_MOTION_MARGIN;
        if cfg!(target_os = "macos") {
            if (target_hwnd - self.last_hwnd_height).abs() > 0.5 {
                self.shrink_generation = self.shrink_generation.wrapping_add(1);
                self.last_hwnd_height = target_hwnd;
                if let Some(id) = self.raw_window_id {
                    resize_floating_window(id, WINDOW_WIDTH, target_hwnd);
                } else {
                    window.resize(size(px(WINDOW_WIDTH), px(target_hwnd)));
                }
                cx.spawn_in(window, async move |weak_view, cx| {
                    let _ = weak_view.update_in(cx, |_, window, cx| {
                        window.refresh();
                        cx.notify();
                    });
                })
                .detach();
            }
            return;
        }

        if target_hwnd > self.last_hwnd_height + 0.5 {
            self.shrink_generation = self.shrink_generation.wrapping_add(1);
            self.last_hwnd_height = target_hwnd;
            window.resize(size(px(WINDOW_WIDTH), px(target_hwnd)));
        } else if target_hwnd < self.last_hwnd_height - 0.5 {
            self.shrink_generation = self.shrink_generation.wrapping_add(1);
            let shrink_gen = self.shrink_generation;
            cx.spawn_in(window, async move |weak_view, cx| {
                cx.background_executor()
                    .timer(NookimMotion::COLLAPSE_SETTLE_DELAY)
                    .await;
                let _ = weak_view.update_in(cx, |this, window, _| {
                    if this.shrink_generation == shrink_gen {
                        let settled = this.desired_window_height() + HWND_MOTION_MARGIN;
                        if (settled - this.last_hwnd_height).abs() > 0.5 {
                            this.last_hwnd_height = settled;
                            window.resize(size(px(WINDOW_WIDTH), px(settled)));
                        }
                    }
                });
            })
            .detach();
        }
    }

    pub(crate) fn switch_view(
        &mut self,
        next: ActiveView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_view != next {
            self.active_view = next;
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
            self.recording_action_id = None;
            self.empty_subview_return_presses = 0;
            self.query.clear();
            self.marked_range = None;
            window.notify_text_input_changed(&self.focus_handle);
            self.refresh();
            self.sync_window_height(window, cx);
            cx.notify();
        }
    }

    fn handle_platform_event(
        &mut self,
        event: PlatformEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PlatformEvent::ToggleLauncher { frontmost } => {
                if self.is_visible && !self.is_hiding && window.is_window_active() {
                    self.hide_window(true, window, cx);
                } else {
                    let was_hidden = !self.is_visible;
                    self.previous_frontmost = Some(frontmost);
                    self.active_view = ActiveView::Launcher;
                    self.recording_action_id = None;
                    self.action_menu_open = false;
                    self.manually_expanded = false;
                    self.empty_subview_return_presses = 0;
                    self.query.clear();
                    self.marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.show_window(was_hidden, window, cx);
                }
            }
            PlatformEvent::ToggleClipboard { frontmost } => {
                if self.is_visible
                    && !self.is_hiding
                    && window.is_window_active()
                    && self.active_view == ActiveView::Clipboard
                {
                    self.hide_window(true, window, cx);
                } else {
                    let was_hidden = !self.is_visible;
                    self.previous_frontmost = Some(frontmost);
                    self.active_view = ActiveView::Clipboard;
                    self.stage_epoch = self.stage_epoch.wrapping_add(1);
                    self.recording_action_id = None;
                    self.action_menu_open = false;
                    self.manually_expanded = false;
                    self.empty_subview_return_presses = 0;
                    self.query.clear();
                    self.marked_range = None;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.show_window(was_hidden, window, cx);
                }
            }
            PlatformEvent::OpenSettings => {
                let was_hidden = !self.is_visible;
                self.active_view = ActiveView::Settings;
                self.stage_epoch = self.stage_epoch.wrapping_add(1);
                self.action_menu_open = false;
                self.empty_subview_return_presses = 0;
                self.show_window(was_hidden, window, cx);
            }
            PlatformEvent::StartScreenshot => {
                self.trigger_screenshot_capture(window, cx);
            }
            PlatformEvent::ToggleTheme => {
                self.toggle_theme(cx);
            }
            PlatformEvent::ToggleKeymapPause => {
                self.toggle_keymap_pause(cx);
            }
            PlatformEvent::EmergencyStopKeymap => {
                self.emergency_stop_keymap(cx);
            }
            PlatformEvent::Quit => {
                self.runtime.keymap.stop();
                self.runtime.daemon.shutdown();
                cx.quit();
            }
            PlatformEvent::ActionHotkey {
                action_id,
                frontmost,
            } => {
                if let Some(snap_act) = WindowSnapAction::from_action_id(&action_id) {
                    let gap_px = self
                        .runtime
                        .config
                        .lock()
                        .map(|c| c.shared.window_gap_px)
                        .unwrap_or(0);
                    let _ = self
                        .runtime
                        .window_mgr
                        .execute_snap(snap_act, &frontmost, gap_px);
                }
            }
        }
    }

    fn show_window(&mut self, recenter: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.hide_epoch = self.hide_epoch.wrapping_add(1);
        self.is_hiding = false;
        self.is_visible = true;
        self.show_epoch = self.show_epoch.wrapping_add(1);
        self.last_shown_at = Instant::now();
        self.refresh();
        let target_hwnd = self.desired_window_height() + HWND_MOTION_MARGIN;
        self.shrink_generation = self.shrink_generation.wrapping_add(1);
        if (target_hwnd - self.last_hwnd_height).abs() > 0.5 {
            self.last_hwnd_height = target_hwnd;
            if cfg!(target_os = "macos")
                && let Some(id) = self.raw_window_id
            {
                resize_floating_window(id, WINDOW_WIDTH, target_hwnd);
            } else {
                window.resize(size(px(WINDOW_WIDTH), px(target_hwnd)));
            }
        }
        if let Some(id) = self.raw_window_id {
            show_and_focus_native_window(id, recenter);
        }
        window.activate_window();
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn hide_window(&mut self, restore_focus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_visible || self.is_hiding {
            return;
        }
        self.action_menu_open = false;
        self.recording_action_id = None;
        let restore_target = if restore_focus {
            self.previous_frontmost
                .as_ref()
                .and_then(|f| f.window_id.or(f.pid.map(u64::from)))
        } else {
            None
        };

        if cfg!(target_os = "macos") {
            self.hide_epoch = self.hide_epoch.wrapping_add(1);
            self.is_hiding = false;
            self.is_visible = false;
            self.manually_expanded = false;
            if !self.query.is_empty() {
                self.query.clear();
                self.marked_range = None;
                window.notify_text_input_changed(&self.focus_handle);
            }
            if let Some(id) = self.raw_window_id {
                hide_native_window(id, restore_target);
            }
            cx.notify();
            return;
        }

        self.is_hiding = true;
        self.hide_epoch = self.hide_epoch.wrapping_add(1);
        let current_hide_epoch = self.hide_epoch;
        cx.notify();

        cx.spawn_in(window, async move |weak_view, cx| {
            cx.background_executor()
                .timer(NookimMotion::FAST + Duration::from_millis(10))
                .await;
            let _ = weak_view.update_in(cx, |this, _, cx| {
                if this.is_hiding && this.hide_epoch == current_hide_epoch {
                    this.is_hiding = false;
                    this.is_visible = false;
                    if let Some(id) = this.raw_window_id {
                        hide_native_window(id, restore_target);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn trigger_screenshot_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_visible = self.is_visible;
        if was_visible {
            self.hide_epoch = self.hide_epoch.wrapping_add(1);
            self.is_hiding = false;
            self.is_visible = false;
            self.action_menu_open = false;
            self.recording_action_id = None;
            if let Some(id) = self.raw_window_id {
                hide_native_window(id, None);
            }
            cx.notify();
        }

        let delay_ms = if was_visible { 55 } else { 0 };
        cx.spawn_in(window, async move |weak_view, cx| {
            if delay_ms > 0 {
                cx.background_executor()
                    .timer(Duration::from_millis(delay_ms))
                    .await;
            }
            let captured = cx
                .background_executor()
                .spawn(async { capture_active_monitor() })
                .await;

            match captured {
                Ok(screen) => {
                    let _ = cx.update(|_window, app| {
                        let _ = open_capture_overlay(screen, app);
                    });
                }
                Err(err) => {
                    let _ = weak_view.update_in(cx, |this, _, cx| {
                        this.status_hint = Some(format!("截屏失败: {err}"));
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn perform_auto_paste(&mut self, text: String, cx: &mut Context<Self>) {
        self.runtime.clipboard.mark_self_copied(&text);
        self.is_hiding = false;
        self.is_visible = false;
        self.action_menu_open = false;
        self.query.clear();
        self.empty_subview_return_presses = 0;

        let target_front = self.previous_frontmost.clone();
        if let Some(id) = self.raw_window_id {
            hide_native_window(id, target_front.as_ref().and_then(|f| f.window_id));
        }

        let platform = self.runtime.platform.clone();
        std::thread::spawn(move || {
            let _ = platform.auto_paste_text(&text, target_front.as_ref());
        });
        cx.notify();
    }

    pub(crate) fn perform_auto_paste_image(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.runtime.clipboard.mark_self_copied_image(&path);
        self.is_hiding = false;
        self.is_visible = false;
        self.action_menu_open = false;
        self.query.clear();
        self.empty_subview_return_presses = 0;

        let target_front = self.previous_frontmost.clone();
        if let Some(id) = self.raw_window_id {
            hide_native_window(id, target_front.as_ref().and_then(|f| f.window_id));
        }

        std::thread::spawn(move || {
            let _ = nookim_platform::auto_paste_png_file(&path, target_front.as_ref());
        });
        cx.notify();
    }

    pub(crate) fn pin_clipboard_image(
        &mut self,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(bytes) = std::fs::read(path) else {
            self.status_hint = Some("读取剪贴板图片文件失败".into());
            cx.notify();
            return;
        };
        let Ok(cropped) = nookim_platform::capture::decode_png_to_cropped(&bytes) else {
            self.status_hint = Some("解码剪贴板图片失败".into());
            cx.notify();
            return;
        };
        let monitors = self.runtime.platform.list_monitors();
        let active_mon = monitors
            .iter()
            .find(|m| m.is_primary)
            .or_else(|| monitors.first());
        let (scale, phys_x, phys_y) = match active_mon {
            Some(m) => {
                let s = m.scale_factor.max(1.0);
                let mx = (m.work_x as f32 * s).round() as i32;
                let my = (m.work_y as f32 * s).round() as i32;
                let mw = (m.work_width as f32 * s).round() as i32;
                let mh = (m.work_height as f32 * s).round() as i32;
                let px = mx + ((mw - cropped.width as i32) / 2).max(24);
                let py = my + ((mh - cropped.height as i32) / 2).max(48);
                (s, px, py)
            }
            None => (1.0, 240, 180),
        };

        self.hide_window(false, window, cx);
        let _ = crate::pin_window::open_pin_window(cropped, phys_x, phys_y, scale, cx);
    }

    pub(crate) fn auto_paste_selected_clipboard(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() else {
            return;
        };
        if rec.kind == ClipboardKind::Image
            && let Some(path) = rec.image_path
        {
            self.perform_auto_paste_image(path, cx);
        } else {
            self.perform_auto_paste(rec.content, cx);
        }
    }

    pub(crate) fn toggle_clipboard_pin(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Some(pinned) = self.runtime.clipboard.toggle_pin(id) {
            self.status_hint = Some(if pinned { "已置顶该条记录" } else { "已取消置顶" }.into());
            self.refresh();
            cx.notify();
        }
    }

    pub(crate) fn delete_clipboard_item(&mut self, id: i64, cx: &mut Context<Self>) {
        self.runtime.clipboard.delete(id);
        self.status_hint = Some("已删除该条记录".into());
        self.refresh();
        cx.notify();
    }

    pub(crate) fn clear_unpinned_clipboard(&mut self, cx: &mut Context<Self>) {
        self.runtime.clipboard.clear_unpinned();
        self.status_hint = Some("已清空未置顶剪贴板历史".into());
        self.refresh();
        cx.notify();
    }

    pub(crate) fn toggle_clipboard_smart_suggest(&mut self, cx: &mut Context<Self>) {
        let mut next = true;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.clipboard_smart_suggest = !cfg.shared.clipboard_smart_suggest;
            next = cfg.shared.clipboard_smart_suggest;
            let _ = cfg.save_all();
        }
        self.runtime.clipboard.set_smart_suggest_enabled(next);
        self.status_hint = Some(
            if next {
                "已开启 30 秒空态智能秒荐"
            } else {
                "已关闭 30 秒空态秒荐"
            }
            .into(),
        );
        self.refresh();
        cx.notify();
    }

    pub(crate) fn add_clipboard_excluded_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let raw = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let proc_name = raw.trim().trim_matches('"');
        if proc_name.is_empty() || proc_name.len() > 80 {
            self.status_hint = Some("请先复制进程名（如 1Password.exe / KeePassXC.exe）".into());
            cx.notify();
            return;
        }
        let clean = Path::new(proc_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(proc_name)
            .to_string();
        if let Ok(mut cfg) = self.runtime.config.lock()
            && !cfg
                .shared
                .clipboard_excluded_apps
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&clean))
        {
            cfg.shared.clipboard_excluded_apps.push(clean.clone());
            let _ = cfg.save_all();
            self.runtime
                .clipboard
                .set_excluded_apps(cfg.shared.clipboard_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已加入剪贴板隐私排除名单：{clean}"));
        cx.notify();
    }

    pub(crate) fn remove_clipboard_excluded(&mut self, app_name: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared
                .clipboard_excluded_apps
                .retain(|x| !x.eq_ignore_ascii_case(app_name));
            let _ = cfg.save_all();
            self.runtime
                .clipboard
                .set_excluded_apps(cfg.shared.clipboard_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已移除剪贴板排除进程：{app_name}"));
        cx.notify();
    }

    pub(crate) fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.theme = self.theme.toggle();
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.theme = match self.theme.mode {
                ThemeMode::SmokedTitanium => "smoked_titanium".into(),
                ThemeMode::AnodizedSilver => "anodized_silver".into(),
            };
            let _ = cfg.save_all();
        }
        cx.notify();
    }

    pub(crate) fn toggle_blur_to_hide(&mut self, cx: &mut Context<Self>) {
        self.blur_to_hide = !self.blur_to_hide;
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.blur_to_hide = self.blur_to_hide;
            let _ = cfg.save_all();
        }
        self.status_hint = Some(if self.blur_to_hide {
            "已开启失焦自动收起".into()
        } else {
            "已关闭失焦收起".into()
        });
        cx.notify();
    }

    pub(crate) fn toggle_autostart(&mut self, cx: &mut Context<Self>) {
        let next = !self.autostart_enabled;
        match set_autostart_enabled(next) {
            Ok(()) => {
                self.autostart_enabled = next;
                self.status_hint = Some(if next {
                    "已开启开机自启".into()
                } else {
                    "已关闭开机自启".into()
                });
            }
            Err(err) => {
                self.status_hint = Some(format!("自启设置失败：{err}"));
            }
        }
        cx.notify();
    }

    pub(crate) fn rescan_apps(&mut self, cx: &mut Context<Self>) {
        let count = self.runtime.launcher.rescan_apps();
        self.refresh();
        self.status_hint = Some(format!("已刷新索引：{count} 个本机应用"));
        cx.notify();
    }

    pub(crate) fn export_config_bundle(&mut self, cx: &mut Context<Self>) {
        let outcome = self.runtime.config.lock().ok().map(|cfg| {
            let path = cfg.default_bundle_path();
            cfg.export_bundle_to_file(&path)
        });
        match outcome {
            Some(Ok(summary)) => {
                let path_str = summary.path.to_string_lossy().to_string();
                let _ = self.runtime.platform.copy_text(&path_str);
                self.status_hint = Some(format!(
                    "已导出配置包（{} 工作区 / {} 网址，不含本地路径与密钥），路径已复制",
                    summary.workspaces_count, summary.quicklinks_count
                ));
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("导出配置包失败：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    pub(crate) fn import_config_bundle(&mut self, cx: &mut Context<Self>) {
        let outcome = self.runtime.config.lock().ok().map(|mut cfg| {
            let path = cfg.default_bundle_path();
            let report = cfg.import_bundle_from_file(&path)?;
            let next_theme = cfg.shared.theme.clone();
            let smart_suggest = cfg.shared.clipboard_smart_suggest;
            Ok::<_, nookim_kernel::ConfigError>((report, next_theme, smart_suggest))
        });

        match outcome {
            Some(Ok((report, next_theme, smart_suggest))) => {
                self.theme = if next_theme == "anodized_silver" {
                    NookimTheme::anodized_silver()
                } else {
                    NookimTheme::smoked_titanium()
                };
                self.runtime
                    .clipboard
                    .set_smart_suggest_enabled(smart_suggest);
                self.sync_catalog_to_launcher();
                self.refresh();
                if report.missing_workspace_bindings.is_empty() {
                    self.status_hint = Some("已导入配置包并即时生效".into());
                } else {
                    self.status_hint = Some(format!(
                        "已导入配置包，有 {} 个逻辑工作区待重绑本机目录",
                        report.missing_workspace_bindings.len()
                    ));
                }
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("导入配置包失败（请确认桌面存在 nookim-config-bundle.json）：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    pub(crate) fn rebind_workspace_local_path(
        &mut self,
        workspace_id: String,
        local_path: String,
        cx: &mut Context<Self>,
    ) {
        let res = self
            .runtime
            .config
            .lock()
            .ok()
            .map(|mut cfg| cfg.rebind_workspace_path(&workspace_id, local_path.clone()));
        match res {
            Some(Ok(())) => {
                self.sync_catalog_to_launcher();
                self.refresh();
                self.status_hint = Some(format!("已绑定本地目录：{local_path}"));
            }
            Some(Err(err)) => {
                self.status_hint = Some(format!("重绑失败：{err}"));
            }
            None => {}
        }
        cx.notify();
    }

    fn sync_catalog_to_launcher(&self) {
        if let Ok(cfg) = self.runtime.config.lock() {
            let workspaces = cfg
                .shared
                .workspaces
                .iter()
                .filter_map(|ws| {
                    let path = cfg.device.workspace_paths.get(&ws.id)?.clone();
                    Some(WorkspaceItem::new(
                        ws.id.clone(),
                        ws.label.clone(),
                        ws.alias.clone(),
                        path,
                    ))
                })
                .collect();
            let quicklinks = cfg
                .shared
                .quicklinks
                .iter()
                .map(|ql| {
                    QuicklinkItem::new(
                        ql.id.clone(),
                        ql.title.clone(),
                        ql.url_template.clone(),
                        ql.keyword.clone(),
                    )
                })
                .collect();
            self.runtime.launcher.set_workspaces(workspaces);
            self.runtime.launcher.set_quicklinks(quicklinks);
        }
    }

    pub(crate) fn add_workspace_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let raw = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let trimmed = raw.trim().trim_matches('"');
        if trimmed.is_empty() {
            self.status_hint = Some("剪贴板为空：请先复制一个本机目录路径".into());
            cx.notify();
            return;
        }
        let path = Path::new(trimmed);
        if !path.is_dir() {
            self.status_hint = Some(format!("剪贴板内容不是有效目录：{trimmed}"));
            cx.notify();
            return;
        }
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("目录")
            .to_string();
        let ws_id = format!(
            "ws.{}.{}",
            label.to_ascii_lowercase().replace(' ', "_"),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() % 10000)
                .unwrap_or(0)
        );
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.workspaces.push(LogicalWorkspace {
                id: ws_id.clone(),
                label: label.clone(),
                alias: None,
            });
            cfg.device
                .workspace_paths
                .insert(ws_id, trimmed.to_string());
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.status_hint = Some(format!("已添加常用目录：{label}"));
        cx.notify();
    }

    pub(crate) fn remove_workspace(&mut self, ws_id: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.workspaces.retain(|w| w.id != ws_id);
            cfg.device.workspace_paths.remove(ws_id);
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.status_hint = Some("已移除常用目录".into());
        cx.notify();
    }

    pub(crate) fn add_quicklink_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let raw = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let url = raw.trim();
        if !url.starts_with("http://") && !url.starts_with("https://") {
            self.status_hint = Some("剪贴板不是网址：请先复制 http(s):// 链接".into());
            cx.notify();
            return;
        }
        let host = url
            .split("://")
            .nth(1)
            .and_then(|rest| rest.split('/').next())
            .unwrap_or("快捷网址")
            .trim_start_matches("www.");
        let ql_id = format!(
            "ql.{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() % 100000)
                .unwrap_or(0)
        );
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.quicklinks.push(Quicklink {
                id: ql_id,
                title: host.to_string(),
                url_template: url.to_string(),
                keyword: None,
            });
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.status_hint = Some(format!("已添加快捷网址：{host}"));
        cx.notify();
    }

    pub(crate) fn remove_quicklink(&mut self, ql_id: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.quicklinks.retain(|q| q.id != ql_id);
            let _ = cfg.save_all();
        }
        self.sync_catalog_to_launcher();
        self.refresh();
        self.status_hint = Some("已移除快捷网址".into());
        cx.notify();
    }

    pub(crate) fn toggle_hotkey_recording(&mut self, action_id: &str, cx: &mut Context<Self>) {
        if self.recording_action_id.as_deref() == Some(action_id) {
            self.recording_action_id = None;
        } else {
            self.recording_action_id = Some(action_id.to_string());
            self.status_hint = Some("请直接按下新的组合键（Esc 取消）".into());
        }
        cx.notify();
    }

    fn apply_recorded_hotkey(
        &mut self,
        action_id: &str,
        candidate: HotkeySpec,
        cx: &mut Context<Self>,
    ) {
        let static_err = match (self.runtime.actions.lock(), self.runtime.hotkeys.lock()) {
            (Ok(actions), Ok(hotkeys)) => hotkeys.check_conflict(&actions, action_id, &candidate),
            _ => None,
        };
        if let Some(conflict) = static_err {
            self.status_hint = Some(format!("绑定拦截：{}（原绑定已保留）", conflict.summary()));
            self.recording_action_id = None;
            cx.notify();
            return;
        }

        let is_window_action = action_id.starts_with("window.");
        if action_id == ACTION_LAUNCHER_TOGGLE
            || action_id == ACTION_SCREENSHOT_CAPTURE
            || action_id == ACTION_CLIPBOARD_OPEN
            || is_window_action
        {
            let prev_binding = self
                .runtime
                .hotkeys
                .lock()
                .ok()
                .and_then(|r| r.get(action_id).and_then(|e| e.binding.clone()));

            let status = if action_id == ACTION_LAUNCHER_TOGGLE {
                self.runtime.daemon.rebind_launcher_hotkey(Some(&candidate))
            } else if action_id == ACTION_SCREENSHOT_CAPTURE {
                self.runtime
                    .daemon
                    .rebind_screenshot_hotkey(Some(&candidate))
            } else if action_id == ACTION_CLIPBOARD_OPEN {
                self.runtime
                    .daemon
                    .rebind_clipboard_hotkey(Some(&candidate))
            } else {
                self.runtime
                    .daemon
                    .rebind_action_hotkey(action_id, Some(&candidate))
            };
            if let Some(conflict_note) = status.conflict_note {
                if let Some(prev) = prev_binding.as_ref() {
                    if action_id == ACTION_LAUNCHER_TOGGLE {
                        let _ = self.runtime.daemon.rebind_launcher_hotkey(Some(prev));
                    } else if action_id == ACTION_SCREENSHOT_CAPTURE {
                        let _ = self.runtime.daemon.rebind_screenshot_hotkey(Some(prev));
                    } else if action_id == ACTION_CLIPBOARD_OPEN {
                        let _ = self.runtime.daemon.rebind_clipboard_hotkey(Some(prev));
                    } else {
                        let _ = self.runtime.daemon.rebind_action_hotkey(action_id, Some(prev));
                    }
                }
                self.status_hint = Some(format!("{conflict_note}（已保留原快捷键）"));
                self.recording_action_id = None;
                cx.notify();
                return;
            }
        }

        if let (Ok(actions), Ok(mut hotkeys)) =
            (self.runtime.actions.lock(), self.runtime.hotkeys.lock())
            && hotkeys.bind(&actions, action_id, candidate.clone()).is_ok()
        {
            if let Ok(mut cfg) = self.runtime.config.lock() {
                cfg.platform
                    .hotkeys
                    .insert(action_id.to_string(), Some(candidate.canonical()));
                let _ = cfg.save_all();
            }
            self.sync_tray_indicator(&hotkeys);
            self.status_hint = Some(format!(
                "已绑定并立即生效：{}",
                candidate.display(cfg!(target_os = "macos"))
            ));
        }

        self.recording_action_id = None;
        cx.notify();
    }

    pub(crate) fn clear_hotkey(&mut self, action_id: &str, cx: &mut Context<Self>) {
        if action_id == ACTION_LAUNCHER_TOGGLE {
            let _ = self.runtime.daemon.rebind_launcher_hotkey(None);
        } else if action_id == ACTION_SCREENSHOT_CAPTURE {
            let _ = self.runtime.daemon.rebind_screenshot_hotkey(None);
        } else if action_id == ACTION_CLIPBOARD_OPEN {
            let _ = self.runtime.daemon.rebind_clipboard_hotkey(None);
        } else if action_id.starts_with("window.") {
            let _ = self.runtime.daemon.rebind_action_hotkey(action_id, None);
        }
        if let Ok(mut hotkeys) = self.runtime.hotkeys.lock() {
            hotkeys.unbind(action_id);
            self.sync_tray_indicator(&hotkeys);
        }
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.hotkeys.insert(action_id.to_string(), None);
            let _ = cfg.save_all();
        }
        self.recording_action_id = None;
        self.status_hint = Some("已清除快捷键绑定".into());
        cx.notify();
    }

    pub(crate) fn reset_hotkey_default(&mut self, action_id: &str, cx: &mut Context<Self>) {
        let default_spec = self.runtime.actions.lock().ok().and_then(|a| {
            a.get(action_id)
                .and_then(|s| s.default_hotkey.as_deref())
                .and_then(HotkeySpec::parse)
        });

        if let Some(spec) = default_spec {
            self.apply_recorded_hotkey(action_id, spec, cx);
        } else {
            self.clear_hotkey(action_id, cx);
        }
    }

    pub(crate) fn refresh(&mut self) {
        if let Ok(mut sup) = self.runtime.supervisor.lock() {
            let launcher_query = if self.active_view == ActiveView::Launcher {
                self.query.as_str()
            } else {
                ""
            };
            self.hits = sup.query(launcher_query, None);
            self.modules = sup.snapshots();
            if self.selected >= self.hits.len() {
                self.selected = 0;
            }
        }
        if self.active_view == ActiveView::Clipboard {
            self.clipboard_records = self.runtime.clipboard.records(&self.query);
            if self.clipboard_selected >= self.clipboard_records.len() {
                self.clipboard_selected = 0;
            }
        }
        if self.active_view == ActiveView::Snippets {
            self.snippet_items = self.runtime.snippets.search(&self.query);
            if self.snippet_selected >= self.snippet_items.len() {
                self.snippet_selected = 0;
            }
        }
        if self.active_view == ActiveView::Stash {
            self.stash_items = self.runtime.stash.search(&self.query);
            if self.stash_selected >= self.stash_items.len() {
                self.stash_selected = 0;
            }
        }
    }

    pub(crate) fn set_window_gap_px(&mut self, gap_px: u32, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.window_gap_px = gap_px;
            let _ = cfg.save_all();
        }
        self.status_hint = Some(format!("已切换分屏边距为 {gap_px}px"));
        cx.notify();
    }

    pub(crate) fn set_ssh_terminal_app(&mut self, app: Option<String>, cx: &mut Context<Self>) {
        self.runtime.ssh.set_preferred_terminal(app.clone());
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.ssh_terminal_app = app.clone();
            let _ = cfg.save_all();
        }
        self.status_hint = Some(format!(
            "已切换 SSH 首选终端：{}",
            app.unwrap_or_else(|| "默认".into())
        ));
        cx.notify();
    }

    pub(crate) fn set_ai_model_mirror(&mut self, mirror: ModelMirror, cx: &mut Context<Self>) {
        let custom = self
            .runtime
            .config
            .lock()
            .ok()
            .and_then(|c| c.device.ai_custom_mirror_url.clone());
        self.runtime.model_hub.set_mirror(mirror, custom);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_model_mirror = mirror.as_config_str().into();
            let _ = cfg.save_all();
        }
        self.status_hint = Some(format!("已切换模型下载源：{}", mirror.label()));
        cx.notify();
    }

    pub(crate) fn set_ai_idle_unload_secs(&mut self, secs: u64, cx: &mut Context<Self>) {
        self.runtime.ocr_translate.set_idle_unload_secs(secs);
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_idle_unload_secs = secs;
            let _ = cfg.save_all();
        }
        self.status_hint = Some(format!("翻译引擎空闲回收：{} 分钟", secs / 60));
        cx.notify();
    }

    pub(crate) fn set_ai_translate_tier(&mut self, tier: ModelAssetId, cx: &mut Context<Self>) {
        self.runtime.ocr_translate.set_translate_tier(tier);
        let key = match tier {
            ModelAssetId::HyMt2Light2Bit => "hy-mt2-1.8b-2bit",
            _ => "hy-mt3-1.8b-q4_k_m",
        };
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.shared.ai_translate_tier = key.into();
            let _ = cfg.save_all();
        }
        self.status_hint = Some(format!("已切换翻译模型：{}", tier.display_name()));
        cx.notify();
    }

    pub(crate) fn toggle_module(
        &mut self,
        module_id: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut new_state = None;
        if let Ok(mut sup) = self.runtime.supervisor.lock() {
            match sup.toggle_module(module_id) {
                Ok(state) => {
                    new_state = Some(state.clone());
                    self.status_hint = Some(match state {
                        ModuleState::Active => format!("已启用 {module_id}"),
                        ModuleState::Disabled => format!("已关闭 {module_id}"),
                        ModuleState::UnsupportedOs => format!("{module_id} 不支持当前系统"),
                        ModuleState::Faulted(err) => err,
                    });
                }
                Err(err) => self.status_hint = Some(err),
            }
        }
        if let (Some(state), Ok(actions), Ok(mut hotkeys)) = (
            new_state,
            self.runtime.actions.lock(),
            self.runtime.hotkeys.lock(),
        ) {
            match state {
                ModuleState::Disabled => hotkeys.suspend_module(&actions, module_id),
                ModuleState::Active => hotkeys.resume_module(&actions, module_id),
                _ => {}
            }
            self.sync_tray_indicator(&hotkeys);
        }
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    pub(crate) fn toggle_keymap_enabled(&mut self, cx: &mut Context<Self>) {
        let cur = self.runtime.keymap.state();
        let enable = matches!(
            cur,
            KeymapRuntimeState::Disabled
                | KeymapRuntimeState::EmergencyStopped
                | KeymapRuntimeState::Faulted(_)
        );

        if enable {
            match self.runtime.keymap.start() {
                Ok(()) => {
                    if let Ok(mut cfg) = self.runtime.config.lock() {
                        cfg.platform.windows_mac_keymap_enabled = true;
                        let _ = cfg.save_all();
                    }
                    if let Ok(mut hk) = self.runtime.hotkeys.lock() {
                        hk.set_windows_mac_keymap_active(true);
                        self.sync_tray_indicator(&hk);
                    }
                    self.status_hint = Some("已启用 Windows Mac 键位层（独立子进程运行）".into());
                }
                Err(reason) => {
                    self.status_hint = Some(reason);
                }
            }
        } else {
            self.runtime.keymap.stop();
            if let Ok(mut cfg) = self.runtime.config.lock() {
                cfg.platform.windows_mac_keymap_enabled = false;
                let _ = cfg.save_all();
            }
            if let Ok(mut hk) = self.runtime.hotkeys.lock() {
                hk.set_windows_mac_keymap_active(false);
                self.sync_tray_indicator(&hk);
            }
            self.status_hint = Some("已关闭 Mac 键位并彻底退出 Worker 进程".into());
        }
        cx.notify();
    }

    pub(crate) fn toggle_keymap_pause(&mut self, cx: &mut Context<Self>) {
        match self.runtime.keymap.state() {
            KeymapRuntimeState::Paused => {
                self.runtime.keymap.set_paused(false);
                self.status_hint = Some("已恢复 Mac 键位".into());
            }
            KeymapRuntimeState::Active
            | KeymapRuntimeState::SuspendedApp(_)
            | KeymapRuntimeState::SuspendedElevated => {
                self.runtime.keymap.set_paused(true);
                self.status_hint = Some("已暂停 Mac 键位（原生键盘已恢复）".into());
            }
            _ => {
                self.status_hint = Some("Mac 键位当前未启用".into());
            }
        }
        cx.notify();
    }

    pub(crate) fn emergency_stop_keymap(&mut self, cx: &mut Context<Self>) {
        self.runtime.keymap.emergency_stop();
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform.windows_mac_keymap_enabled = false;
            let _ = cfg.save_all();
        }
        if let Ok(mut hk) = self.runtime.hotkeys.lock() {
            hk.set_windows_mac_keymap_active(false);
            self.sync_tray_indicator(&hk);
        }
        self.status_hint = Some("已执行紧急停止：全部合成键已释放，键盘恢复原生".into());
        cx.notify();
    }

    pub(crate) fn add_excluded_app_from_clipboard(&mut self, cx: &mut Context<Self>) {
        let raw = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap_or_default();
        let proc_name = raw.trim().trim_matches('"');
        if proc_name.is_empty() || proc_name.len() > 80 {
            self.status_hint = Some("请先复制进程名（例如 mstsc.exe 或 GameViewer.exe）".into());
            cx.notify();
            return;
        }
        let clean = Path::new(proc_name)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(proc_name)
            .to_string();
        if let Ok(mut cfg) = self.runtime.config.lock()
            && !cfg
                .platform
                .keymap_excluded_apps
                .iter()
                .any(|x| x.eq_ignore_ascii_case(&clean))
        {
            cfg.platform.keymap_excluded_apps.push(clean.clone());
            let _ = cfg.save_all();
            self.runtime
                .keymap
                .update_excluded_apps(cfg.platform.keymap_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已加入自动挂起排除名单：{clean}"));
        cx.notify();
    }

    pub(crate) fn remove_excluded_app(&mut self, app_name: &str, cx: &mut Context<Self>) {
        if let Ok(mut cfg) = self.runtime.config.lock() {
            cfg.platform
                .keymap_excluded_apps
                .retain(|x| !x.eq_ignore_ascii_case(app_name));
            let _ = cfg.save_all();
            self.runtime
                .keymap
                .update_excluded_apps(cfg.platform.keymap_excluded_apps.clone());
        }
        self.status_hint = Some(format!("已从排除名单移除：{app_name}"));
        cx.notify();
    }

    fn sync_tray_indicator(&self, hotkeys: &HotkeyRegistry) {
        let hk_status = self.runtime.daemon.hotkey_status();
        let active_hk = hk_status.active_hotkey.as_deref().unwrap_or("未绑定");
        let km_state = self.runtime.keymap.state();

        let (tray_state, tip) = if hotkeys.has_any_conflict()
            || hk_status.conflict_note.is_some()
            || matches!(
                km_state,
                KeymapRuntimeState::Faulted(_) | KeymapRuntimeState::EmergencyStopped
            ) {
            (
                TrayState::Attention,
                format!(
                    "桌角 · Nookim（{} · {active_hk}）",
                    km_state.display_label()
                ),
            )
        } else if matches!(
            km_state,
            KeymapRuntimeState::Paused
                | KeymapRuntimeState::SuspendedApp(_)
                | KeymapRuntimeState::SuspendedElevated
        ) {
            (
                TrayState::Paused,
                format!("桌角 · Nookim（Mac 键位{}）", km_state.display_label()),
            )
        } else {
            (TrayState::Normal, format!("桌角 · Nookim（{active_hk}）"))
        };

        self.runtime.daemon.set_tray_state(tray_state, &tip);
    }

    pub(crate) fn execute_module_action(
        &mut self,
        module_id: &str,
        action_id: &str,
        payload: Payload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if module_id == "builtin.window_mgr"
            && let Some(snap_act) = WindowSnapAction::from_action_id(action_id)
        {
            let target = self
                .previous_frontmost
                .clone()
                .unwrap_or_default();
            let gap_px = self
                .runtime
                .config
                .lock()
                .map(|c| c.shared.window_gap_px)
                .unwrap_or(0);
            match self
                .runtime
                .window_mgr
                .execute_snap(snap_act, &target, gap_px)
            {
                Ok(msg) => {
                    self.status_hint = Some(msg);
                    self.hide_window(true, window, cx);
                }
                Err(err) => {
                    self.status_hint = Some(err);
                    cx.notify();
                }
            }
            return;
        }

        let translate_seed = self
            .query
            .trim()
            .strip_prefix("tr ")
            .or_else(|| self.query.trim().strip_prefix("翻译 "))
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let outcome = if let Ok(mut sup) = self.runtime.supervisor.lock() {
            sup.execute(module_id, action_id, payload)
        } else {
            return;
        };

        match outcome {
            Ok(ActionOutcome::OpenSurface(handle)) => {
                match handle.surface_id.as_str() {
                    "clipboard.history" => self.switch_view(ActiveView::Clipboard, window, cx),
                    "capture.overlay" => self.trigger_screenshot_capture(window, cx),
                    "scratchpad.main" => self.switch_view(ActiveView::Scratchpad, window, cx),
                    "snippets.main" => self.switch_view(ActiveView::Snippets, window, cx),
                    "stash.main" => self.switch_view(ActiveView::Stash, window, cx),
                    "ocr_translate.main" => {
                        self.switch_view(ActiveView::OcrTranslate, window, cx);
                        if action_id == "translate_open"
                            && let Some(txt) = translate_seed
                        {
                            self.run_translate_text(txt, cx);
                        }
                    }
                    "peer_link.main" => self.switch_view(ActiveView::PeerLink, window, cx),
                    "sync_overview" => {
                        self.settings_tab = SettingsTab::Sync;
                        self.switch_view(ActiveView::Settings, window, cx);
                    }
                    _ => {}
                }
            }
            Ok(ActionOutcome::OpenExternalUrl(url)) => {
                let _ = self.runtime.platform.open_external(&url);
                self.hide_window(false, window, cx);
            }
            Ok(ActionOutcome::SpawnDetached { program, args }) => {
                match self.runtime.platform.spawn_detached(&program, &args) {
                    Ok(()) => {
                        self.status_hint = None;
                        self.hide_window(false, window, cx);
                    }
                    Err(err) => {
                        self.status_hint = Some(format!("启动失败：{err}"));
                        cx.notify();
                    }
                }
            }
            Ok(ActionOutcome::CopyToClipboard(text)) => {
                self.runtime.clipboard.mark_self_copied(&text);
                let _ = self.runtime.platform.copy_text(&text);
                self.status_hint = Some("已复制到剪贴板".into());
                self.hide_window(true, window, cx);
            }
            Ok(ActionOutcome::AutoPaste(text)) => {
                self.perform_auto_paste(text, cx);
            }
            Ok(ActionOutcome::StatusHint(msg)) => {
                self.status_hint = Some(msg);
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            Ok(ActionOutcome::Done) => {
                self.status_hint = None;
                self.hide_window(false, window, cx);
            }
            Ok(_) => {
                self.status_hint = Some("已执行".into());
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            Err(err) => {
                self.status_hint = Some(err.to_string());
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
        }
    }

    fn run_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_view == ActiveView::Clipboard {
            self.auto_paste_selected_clipboard(window, cx);
            return;
        }
        let Some(hit) = self.hits.get(self.selected).cloned() else {
            return;
        };
        self.execute_module_action(
            &hit.module_id,
            &hit.primary_action.id,
            Payload::Text(hit.title),
            window,
            cx,
        );
    }

    fn current_popover_actions(&self) -> Vec<PopoverAction> {
        let mut items = Vec::new();

        if self.active_view == ActiveView::Clipboard {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipAutoPaste,
                    icon_path: "icons/copy.svg",
                    label: "回贴到前序窗口".into(),
                    hint: "↵",
                });
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipCopyOnly,
                    icon_path: "icons/clipboard.svg",
                    label: if rec.kind == ClipboardKind::Image {
                        "仅复制图片".into()
                    } else {
                        "仅复制纯文本".into()
                    },
                    hint: "复制",
                });
                if rec.kind == ClipboardKind::Image {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipPinImage,
                        icon_path: "icons/pin.svg",
                        label: "钉图到桌面".into(),
                        hint: if cfg!(target_os = "macos") {
                            "⌘P"
                        } else {
                            "Ctrl+P"
                        },
                    });
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipRevealImage,
                        icon_path: "icons/folder.svg",
                        label: "打开图片文件".into(),
                        hint: "",
                    });
                } else if rec.kind == ClipboardKind::Json {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipJsonPretty,
                        icon_path: "icons/braces.svg",
                        label: "格式化 JSON 并回贴".into(),
                        hint: "JSON",
                    });
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipJsonCompact,
                        icon_path: "icons/braces.svg",
                        label: "压缩单行 JSON 并回贴".into(),
                        hint: "压缩",
                    });
                } else if rec.kind == ClipboardKind::Timestamp {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipTimestampCopy,
                        icon_path: "icons/clock.svg",
                        label: "回贴可读时间".into(),
                        hint: "时间",
                    });
                } else if rec.kind == ClipboardKind::Color {
                    if let Some((_, converted)) = parse_and_convert_color(&rec.content) {
                        items.push(PopoverAction {
                            kind: PopoverActionKind::ClipColorConvert,
                            icon_path: "icons/sparkles.svg",
                            label: format!("回贴转换色值（{converted}）"),
                            hint: if cfg!(target_os = "macos") {
                                "⌘R"
                            } else {
                                "Ctrl+R"
                            },
                        });
                    }
                } else if rec.kind == ClipboardKind::Url {
                    items.push(PopoverAction {
                        kind: PopoverActionKind::ClipOpenUrl,
                        icon_path: "icons/globe.svg",
                        label: "浏览器打开链接".into(),
                        hint: "打开",
                    });
                }
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipTogglePin,
                    icon_path: "icons/pin.svg",
                    label: if rec.pinned { "取消置顶" } else { "置顶该条" }.into(),
                    hint: "置顶",
                });
                items.push(PopoverAction {
                    kind: PopoverActionKind::ClipDelete,
                    icon_path: "icons/trash.svg",
                    label: "删除该条记录".into(),
                    hint: "删除",
                });
            }
            items.push(PopoverAction {
                kind: PopoverActionKind::ClipClearUnpinned,
                icon_path: "icons/trash.svg",
                label: "清空未置顶历史".into(),
                hint: "清空",
            });
            return items;
        }

        if self.active_view == ActiveView::Launcher
            && let Some(hit) = self.hits.get(self.selected)
        {
            items.push(PopoverAction {
                kind: PopoverActionKind::ModuleAction {
                    module_id: hit.module_id.clone(),
                    action_id: hit.primary_action.id.clone(),
                },
                icon_path: resolve_icon_path(&hit.primary_action.icon),
                label: format!("{} · {}", hit.primary_action.label, hit.title),
                hint: "↵",
            });
            for sec in &hit.secondary_actions {
                items.push(PopoverAction {
                    kind: PopoverActionKind::ModuleAction {
                        module_id: hit.module_id.clone(),
                        action_id: sec.id.clone(),
                    },
                    icon_path: resolve_icon_path(&sec.icon),
                    label: sec.label.clone(),
                    hint: "",
                });
            }
            items.push(PopoverAction {
                kind: PopoverActionKind::CopyTitle,
                icon_path: "icons/copy.svg",
                label: "复制标题".into(),
                hint: "复制",
            });
        }
        items.push(PopoverAction {
            kind: PopoverActionKind::OpenClipboard,
            icon_path: "icons/clipboard.svg",
            label: "打开剪贴板历史".into(),
            hint: if cfg!(target_os = "macos") {
                "⌥V"
            } else {
                "Ctrl+Shift+V"
            },
        });
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleSettings,
            icon_path: "icons/settings.svg",
            label: if self.active_view == ActiveView::Settings {
                "返回主搜索".into()
            } else {
                "设置中心".into()
            },
            hint: if cfg!(target_os = "macos") {
                "⌘,"
            } else {
                "Ctrl+,"
            },
        });
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleBlur,
            icon_path: "icons/sliders.svg",
            label: if self.blur_to_hide {
                "暂停失焦收起".into()
            } else {
                "开启失焦收起".into()
            },
            hint: "窗口",
        });
        items.push(PopoverAction {
            kind: PopoverActionKind::ToggleTheme,
            icon_path: "icons/command.svg",
            label: match self.theme.mode {
                ThemeMode::SmokedTitanium => "切换阳极亮银主题".into(),
                ThemeMode::AnodizedSilver => "切换烟熏钛灰主题".into(),
            },
            hint: "外观",
        });
        items
    }

    fn run_popover_action(
        &mut self,
        kind: PopoverActionKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.action_menu_open = false;
        match kind {
            PopoverActionKind::ModuleAction {
                module_id,
                action_id,
            } => {
                let payload_text = self
                    .hits
                    .get(self.selected)
                    .map(|h| h.title.clone())
                    .unwrap_or_default();
                self.execute_module_action(
                    &module_id,
                    &action_id,
                    Payload::Text(payload_text),
                    window,
                    cx,
                );
            }
            PopoverActionKind::CopyTitle => {
                if let Some(hit) = self.hits.get(self.selected) {
                    self.runtime.clipboard.mark_self_copied(&hit.title);
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(hit.title.clone()));
                    self.status_hint = Some("已复制".into());
                }
                self.hide_window(true, window, cx);
            }
            PopoverActionKind::ClipAutoPaste => {
                self.auto_paste_selected_clipboard(window, cx);
            }
            PopoverActionKind::ClipCopyOnly => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() {
                    if rec.kind == ClipboardKind::Image
                        && let Some(path) = rec.image_path
                    {
                        self.runtime.clipboard.mark_self_copied_image(&path);
                        let _ = nookim_platform::copy_png_file_to_clipboard(&path);
                        self.status_hint = Some("已复制图片".into());
                    } else {
                        self.runtime.clipboard.mark_self_copied(&rec.content);
                        let _ = self.runtime.platform.copy_text(&rec.content);
                        self.status_hint = Some("已复制纯文本".into());
                    }
                }
                self.hide_window(true, window, cx);
            }
            PopoverActionKind::ClipPinImage => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(path) = rec.image_path
                {
                    self.pin_clipboard_image(&path, window, cx);
                }
            }
            PopoverActionKind::ClipRevealImage => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(path) = rec.image_path
                {
                    let _ = self
                        .runtime
                        .platform
                        .open_external(&path.to_string_lossy());
                    self.hide_window(false, window, cx);
                }
            }
            PopoverActionKind::ClipJsonPretty => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(pretty) = format_json_pretty(&rec.content)
                {
                    self.perform_auto_paste(pretty, cx);
                }
            }
            PopoverActionKind::ClipJsonCompact => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some(compact) = format_json_compact(&rec.content)
                {
                    self.perform_auto_paste(compact, cx);
                }
            }
            PopoverActionKind::ClipTimestampCopy => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some((_, formatted)) = parse_unix_timestamp(&rec.content)
                {
                    self.perform_auto_paste(formatted, cx);
                }
            }
            PopoverActionKind::ClipColorConvert => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                    && let Some((_, converted)) = parse_and_convert_color(&rec.content)
                {
                    self.perform_auto_paste(converted, cx);
                }
            }
            PopoverActionKind::ClipOpenUrl => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned() {
                    let _ = self.runtime.platform.open_external(rec.content.trim());
                    self.hide_window(false, window, cx);
                }
            }
            PopoverActionKind::ClipTogglePin => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                    let id = rec.id;
                    self.toggle_clipboard_pin(id, cx);
                }
            }
            PopoverActionKind::ClipDelete => {
                if let Some(rec) = self.clipboard_records.get(self.clipboard_selected) {
                    let id = rec.id;
                    self.delete_clipboard_item(id, cx);
                }
            }
            PopoverActionKind::ClipClearUnpinned => {
                self.clear_unpinned_clipboard(cx);
            }
            PopoverActionKind::OpenClipboard => {
                self.switch_view(ActiveView::Clipboard, window, cx);
            }
            PopoverActionKind::ToggleSettings => {
                let next = if self.active_view == ActiveView::Settings {
                    ActiveView::Launcher
                } else {
                    ActiveView::Settings
                };
                self.switch_view(next, window, cx);
            }
            PopoverActionKind::ToggleBlur => {
                self.toggle_blur_to_hide(cx);
                self.sync_window_height(window, cx);
            }
            PopoverActionKind::ToggleTheme => {
                self.toggle_theme(cx);
                self.sync_window_height(window, cx);
            }
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(action_id) = self.recording_action_id.clone() {
            if event.keystroke.key == "escape" {
                self.recording_action_id = None;
                self.status_hint = Some("已取消录制，保留原快捷键".into());
                cx.notify();
                return;
            }
            if let Some(spec) = keystroke_to_hotkey_spec(&event.keystroke) {
                self.apply_recorded_hotkey(&action_id, spec, cx);
            } else {
                self.status_hint = Some("请至少包含 1 个修饰键（Ctrl/Alt/Shift）+ 实体键".into());
                cx.notify();
            }
            return;
        }

        if self.marked_range.is_some() {
            return;
        }

        let cmd_mod = if cfg!(target_os = "macos") {
            event.keystroke.modifiers.platform
        } else {
            event.keystroke.modifiers.control
        };

        // Ctrl+Shift+V / ⌘⇧V 快速切换剪贴板历史子视图
        if cmd_mod && event.keystroke.modifiers.shift && event.keystroke.key.eq_ignore_ascii_case("v")
        {
            self.action_menu_open = false;
            let next = if self.active_view == ActiveView::Clipboard {
                ActiveView::Launcher
            } else {
                ActiveView::Clipboard
            };
            self.switch_view(next, window, cx);
            return;
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("k") {
            self.action_menu_open = !self.action_menu_open;
            if self.action_menu_open {
                self.popover_epoch = self.popover_epoch.wrapping_add(1);
            }
            self.action_menu_index = 0;
            self.sync_window_height(window, cx);
            cx.notify();
            return;
        }

        if cmd_mod && event.keystroke.key == "," {
            self.action_menu_open = false;
            let next = if self.active_view == ActiveView::Settings {
                ActiveView::Launcher
            } else {
                ActiveView::Settings
            };
            self.switch_view(next, window, cx);
            return;
        }

        if self.action_menu_open {
            let items = self.current_popover_actions();
            match event.keystroke.key.as_str() {
                "escape" => {
                    self.action_menu_open = false;
                    self.sync_window_height(window, cx);
                    cx.notify();
                }
                "down" => {
                    if !items.is_empty() {
                        self.action_menu_index = (self.action_menu_index + 1) % items.len();
                        cx.notify();
                    }
                }
                "up" => {
                    if !items.is_empty() {
                        self.action_menu_index =
                            (self.action_menu_index + items.len() - 1) % items.len();
                        cx.notify();
                    }
                }
                "enter" => {
                    if let Some(item) = items.get(self.action_menu_index) {
                        let kind = item.kind.clone();
                        self.run_popover_action(kind, window, cx);
                    }
                }
                _ => {}
            }
            return;
        }

        // 剪贴板子视图快捷钉图（⌘P / Ctrl+P 将选中图片直接置顶钉到桌面）
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && cmd_mod
            && event.keystroke.key.eq_ignore_ascii_case("p")
        {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected).cloned()
                && rec.kind == ClipboardKind::Image
                && let Some(path) = rec.image_path
            {
                self.pin_clipboard_image(&path, window, cx);
            }
            return;
        }

        // 剪贴板子视图快捷转换色值（⌘R / Ctrl+R 一键互转 HEX/RGB 并回贴隐藏）
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && cmd_mod
            && event.keystroke.key.eq_ignore_ascii_case("r")
        {
            if let Some(rec) = self.clipboard_records.get(self.clipboard_selected)
                && rec.kind == ClipboardKind::Color
                && let Some((_, converted)) = parse_and_convert_color(&rec.content)
            {
                self.perform_auto_paste(converted, cx);
            }
            return;
        }

        // 剪贴板子视图数字快捷回贴：
        // - 筛选框为空时直接按 1~9，或任意时候按 ⌘1~9 / Ctrl+1~9，立刻回贴对应条目并自动隐藏主窗。
        if self.active_view == ActiveView::Clipboard
            && !self.action_menu_open
            && (self.query.is_empty() || cmd_mod)
            && event.keystroke.key.len() == 1
        {
            let b = event.keystroke.key.as_bytes()[0];
            if (b'1'..=b'9').contains(&b) {
                let idx = (b - b'1') as usize;
                if idx < self.clipboard_records.len() {
                    self.clipboard_selected = idx;
                    self.empty_subview_return_presses = 0;
                    self.auto_paste_selected_clipboard(window, cx);
                }
                return;
            }
        }

        if cmd_mod && event.keystroke.key.eq_ignore_ascii_case("v") {
            if let Some(item) = cx.read_from_clipboard()
                && let Some(text) = item.text()
            {
                if self.active_view == ActiveView::Scratchpad {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    next.push_str(&text);
                    self.runtime.scratchpad.update_content(idx, next);
                    self.scratchpad_error = None;
                    cx.notify();
                    return;
                }
                if self.active_view == ActiveView::Snippets
                    && let Some(draft) = self.snippet_draft.as_mut()
                {
                    draft.active_text_mut().push_str(&text);
                    cx.notify();
                    return;
                }
                let clean = text.trim();
                self.query.push_str(clean);
                self.empty_subview_return_presses = 0;
                window.notify_text_input_changed(&self.focus_handle);
                self.refresh();
                self.sync_window_height(window, cx);
                cx.notify();
            }
            return;
        }

        if self.active_view == ActiveView::Scratchpad {
            match event.keystroke.key.as_str() {
                "enter" => {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    next.push('\n');
                    self.runtime.scratchpad.update_content(idx, next);
                    cx.notify();
                    return;
                }
                "backspace" => {
                    let st = self.runtime.scratchpad.state();
                    let idx = st.active_index;
                    let mut next = st
                        .tabs
                        .get(idx)
                        .map(|t| t.content.clone())
                        .unwrap_or_default();
                    if next.pop().is_some() {
                        self.runtime.scratchpad.update_content(idx, next);
                        self.scratchpad_error = None;
                        cx.notify();
                    }
                    return;
                }
                "escape" => {
                    self.switch_view(ActiveView::Launcher, window, cx);
                    return;
                }
                _ => return,
            }
        }

        if self.active_view == ActiveView::Snippets && self.snippet_draft.is_some() {
            match event.keystroke.key.as_str() {
                "backspace" => {
                    if let Some(d) = self.snippet_draft.as_mut() {
                        d.active_text_mut().pop();
                        cx.notify();
                    }
                    return;
                }
                "enter" => {
                    if cmd_mod {
                        self.save_snippet_draft(cx);
                    } else if let Some(d) = self.snippet_draft.as_mut() {
                        if matches!(d.active_field, crate::snippets_view::SnippetDraftField::Body) {
                            d.body.push('\n');
                        } else {
                            d.active_field = match d.active_field {
                                crate::snippets_view::SnippetDraftField::Title => {
                                    crate::snippets_view::SnippetDraftField::Trigger
                                }
                                crate::snippets_view::SnippetDraftField::Trigger => {
                                    crate::snippets_view::SnippetDraftField::Body
                                }
                                crate::snippets_view::SnippetDraftField::Body => {
                                    crate::snippets_view::SnippetDraftField::Body
                                }
                            };
                        }
                        cx.notify();
                    }
                    return;
                }
                "escape" => {
                    self.snippet_draft = None;
                    cx.notify();
                    return;
                }
                _ => return,
            }
        }

        match event.keystroke.key.as_str() {
            "down" => match self.active_view {
                ActiveView::Launcher => {
                    if !self.is_expanded() {
                        self.manually_expanded = true;
                        self.selected = 0;
                        self.stage_epoch = self.stage_epoch.wrapping_add(1);
                        self.sync_window_height(window, cx);
                        cx.notify();
                    } else if !self.hits.is_empty() {
                        self.selected = (self.selected + 1) % self.hits.len();
                        cx.notify();
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.clipboard_selected =
                            (self.clipboard_selected + 1) % self.clipboard_records.len();
                        cx.notify();
                    }
                }
                ActiveView::Snippets => {
                    if !self.snippet_items.is_empty() {
                        self.snippet_selected =
                            (self.snippet_selected + 1) % self.snippet_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Stash => {
                    if !self.stash_items.is_empty() {
                        self.stash_selected = (self.stash_selected + 1) % self.stash_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Scratchpad | ActiveView::OcrTranslate | ActiveView::PeerLink | ActiveView::Settings => {}
            },
            "up" => match self.active_view {
                ActiveView::Launcher => {
                    if self.is_expanded() && !self.hits.is_empty() {
                        self.selected = (self.selected + self.hits.len() - 1) % self.hits.len();
                        cx.notify();
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.clipboard_selected =
                            (self.clipboard_selected + self.clipboard_records.len() - 1)
                                % self.clipboard_records.len();
                        cx.notify();
                    }
                }
                ActiveView::Snippets => {
                    if !self.snippet_items.is_empty() {
                        self.snippet_selected =
                            (self.snippet_selected + self.snippet_items.len() - 1)
                                % self.snippet_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Stash => {
                    if !self.stash_items.is_empty() {
                        self.stash_selected =
                            (self.stash_selected + self.stash_items.len() - 1)
                                % self.stash_items.len();
                        cx.notify();
                    }
                }
                ActiveView::Scratchpad | ActiveView::OcrTranslate | ActiveView::PeerLink | ActiveView::Settings => {}
            },
            "enter" => match self.active_view {
                ActiveView::Launcher => {
                    if !self.is_expanded() {
                        self.manually_expanded = true;
                        self.stage_epoch = self.stage_epoch.wrapping_add(1);
                        self.sync_window_height(window, cx);
                        cx.notify();
                    } else {
                        self.run_selected(window, cx);
                    }
                }
                ActiveView::Clipboard => {
                    if !self.clipboard_records.is_empty() {
                        self.auto_paste_selected_clipboard(window, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Snippets => {
                    if let Some(item) = self.snippet_items.get(self.snippet_selected).cloned() {
                        self.expand_and_paste_snippet(&item.id, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Stash => {
                    if let Some(item) = self.stash_items.get(self.stash_selected).cloned() {
                        let text = match item.kind {
                            StashKind::File { path } => path.to_string_lossy().to_string(),
                            StashKind::Text { content } => content,
                        };
                        self.runtime.clipboard.mark_self_copied(&text);
                        let _ = self.runtime.platform.copy_text(&text);
                        self.status_hint = Some("已复制暂存项内容".into());
                        cx.notify();
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::OcrTranslate => {
                    if !self.query.trim().is_empty() {
                        let txt = std::mem::take(&mut self.query);
                        window.notify_text_input_changed(&self.focus_handle);
                        self.run_translate_text(txt, cx);
                    } else if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
                ActiveView::Scratchpad | ActiveView::PeerLink | ActiveView::Settings => {
                    if self.query.is_empty() {
                        self.handle_empty_subview_return(window, cx);
                    }
                }
            },
            "backspace" => {
                if self.query.pop().is_some() {
                    self.empty_subview_return_presses = 0;
                    if self.query.is_empty() && self.active_view == ActiveView::Launcher {
                        self.manually_expanded = false;
                    }
                    window.notify_text_input_changed(&self.focus_handle);
                    self.refresh();
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.active_view != ActiveView::Launcher {
                    self.handle_empty_subview_return(window, cx);
                }
            }
            "escape" => {
                if self.active_view != ActiveView::Launcher {
                    if !self.query.is_empty() {
                        self.query.clear();
                        self.marked_range = None;
                        self.empty_subview_return_presses = 0;
                        window.notify_text_input_changed(&self.focus_handle);
                        self.refresh();
                        cx.notify();
                    } else {
                        self.switch_view(ActiveView::Launcher, window, cx);
                    }
                } else if !self.query.is_empty() {
                    self.query.clear();
                    self.marked_range = None;
                    self.manually_expanded = false;
                    window.notify_text_input_changed(&self.focus_handle);
                    self.refresh();
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else if self.manually_expanded {
                    self.manually_expanded = false;
                    self.sync_window_height(window, cx);
                    cx.notify();
                } else {
                    self.hide_window(true, window, cx);
                }
            }
            _ => {}
        }
    }

    fn handle_empty_subview_return(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.empty_subview_return_presses = self.empty_subview_return_presses.saturating_add(1);
        if self.empty_subview_return_presses >= 2 {
            self.status_hint = None;
            self.switch_view(ActiveView::Launcher, window, cx);
        } else {
            self.status_hint = Some("再按一次返回主搜索".into());
            cx.notify();
        }
    }

    pub(crate) fn render_keycap(
        &self,
        label: impl Into<SharedString>,
        emphasized: bool,
    ) -> impl IntoElement {
        let t = self.theme;
        div()
            .min_w(px(22.0))
            .px(px(6.0))
            .h(px(20.0))
            .rounded(px(4.0))
            .bg(t.keycap_bg)
            .border_1()
            .border_color(if emphasized {
                t.selected_border
            } else {
                t.keycap_border
            })
            .flex()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(t.text_primary)
            .child(label.into())
    }

    fn render_launcher_stage(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        if self.hits.is_empty() {
            return div()
                .flex_1()
                .px(px(16.0))
                .py(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(t.text_muted)
                .child("未找到匹配项 · 可输入应用名/简拼、cb 剪贴板、gh 搜索或 > 命令")
                .into_any_element();
        }

        div()
            .flex_1()
            .px(px(8.0))
            .py(px(8.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(self.hits.iter().take(7).enumerate().map(|(idx, hit)| {
                let is_sel = idx == self.selected;
                let bg = if is_sel {
                    t.selected_bg
                } else {
                    gpui::rgba(0x00000000)
                };
                let border = if is_sel {
                    t.selected_border
                } else {
                    gpui::rgba(0x00000000)
                };
                let icon_path = resolve_icon_path(&hit.icon);
                let icon_image = hit.icon_image.clone();
                let title: SharedString = hit.title.clone().into();
                let meta: SharedString = hit.meta.clone().unwrap_or_default().into();
                let signal_color = match hit.signal {
                    RowSignal::Ok => Some(t.signal_ok),
                    RowSignal::Err => Some(t.signal_err),
                    RowSignal::Warn => Some(t.accent_metallic),
                    RowSignal::None => None,
                };

                div()
                    .id(("hit-row", idx))
                    .h(px(38.0))
                    .px(px(12.0))
                    .rounded(px(7.0))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.selected = idx;
                        this.run_selected(window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(if let Some(png_path) = icon_image {
                                img(png_path)
                                    .size(px(20.0))
                                    .rounded(px(4.0))
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element()
                            } else {
                                svg()
                                    .path(icon_path)
                                    .size(px(18.0))
                                    .text_color(if is_sel {
                                        t.accent_metallic
                                    } else {
                                        t.text_muted
                                    })
                                    .into_any_element()
                            })
                            .child(div().text_sm().text_color(t.text_primary).child(title)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .when_some(signal_color, |el, col| {
                                el.child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(col))
                            })
                            .child(div().text_xs().text_color(t.text_muted).child(meta)),
                    )
            }))
            .into_any_element()
    }
}

impl EntityInputHandler for NookimWindow {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let start = utf16_to_utf8(&self.query, range_utf16.start);
        let end = utf16_to_utf8(&self.query, range_utf16.end);
        let lo = start.min(end);
        let hi = start.max(end);
        *adjusted_range = Some(utf8_to_utf16(&self.query, lo)..utf8_to_utf16(&self.query, hi));
        Some(self.query[lo..hi].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = utf8_to_utf16(&self.query, self.query.len());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| {
            let s = utf8_to_utf16(&self.query, r.start.min(self.query.len()));
            let e = utf8_to_utf16(&self.query, r.end.min(self.query.len()));
            s..e
        })
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_menu_open || self.recording_action_id.is_some() {
            return;
        }
        if self.active_view == ActiveView::Scratchpad {
            if !text.is_empty() {
                let st = self.runtime.scratchpad.state();
                let idx = st.active_index;
                let mut next = st
                    .tabs
                    .get(idx)
                    .map(|t| t.content.clone())
                    .unwrap_or_default();
                next.push_str(text);
                self.runtime.scratchpad.update_content(idx, next);
                self.scratchpad_error = None;
                self.marked_range = None;
                cx.notify();
            }
            return;
        }
        if self.active_view == ActiveView::Snippets
            && let Some(draft) = self.snippet_draft.as_mut()
        {
            if !text.is_empty() {
                draft.active_text_mut().push_str(text);
                self.marked_range = None;
                cx.notify();
            }
            return;
        }
        // 剪贴板子视图为空态时，单按 1~9 由快捷编号选中接管，不写入筛选输入框
        if self.active_view == ActiveView::Clipboard
            && self.query.is_empty()
            && text.len() == 1
            && matches!(text.as_bytes()[0], b'1'..=b'9')
        {
            return;
        }
        let target_utf8 = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&self.query, r.start);
                let e = utf16_to_utf8(&self.query, r.end);
                s.min(e)..s.max(e)
            }
            None => self
                .marked_range
                .clone()
                .unwrap_or(self.query.len()..self.query.len()),
        };

        let clamped_start = target_utf8.start.min(self.query.len());
        let clamped_end = target_utf8.end.min(self.query.len());
        let was_expanded = self.is_expanded();
        self.query.replace_range(clamped_start..clamped_end, text);
        self.marked_range = None;
        self.empty_subview_return_presses = 0;
        if self.query.is_empty() && self.active_view == ActiveView::Launcher {
            self.manually_expanded = false;
        }
        if !was_expanded && self.is_expanded() {
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
        }
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.action_menu_open || self.recording_action_id.is_some() {
            return;
        }
        if self.active_view == ActiveView::Scratchpad {
            if !new_text.is_empty() {
                let st = self.runtime.scratchpad.state();
                let idx = st.active_index;
                let mut next = st
                    .tabs
                    .get(idx)
                    .map(|t| t.content.clone())
                    .unwrap_or_default();
                next.push_str(new_text);
                self.runtime.scratchpad.update_content(idx, next);
                self.scratchpad_error = None;
                cx.notify();
            }
            return;
        }
        if self.active_view == ActiveView::Snippets
            && let Some(draft) = self.snippet_draft.as_mut()
        {
            if !new_text.is_empty() {
                draft.active_text_mut().push_str(new_text);
                cx.notify();
            }
            return;
        }
        // 剪贴板子视图为空态时，单按 1~9 由快捷编号选中接管，不写入筛选输入框
        if self.active_view == ActiveView::Clipboard
            && self.query.is_empty()
            && new_text.len() == 1
            && matches!(new_text.as_bytes()[0], b'1'..=b'9')
        {
            return;
        }
        let target_utf8 = match range_utf16 {
            Some(r) => {
                let s = utf16_to_utf8(&self.query, r.start);
                let e = utf16_to_utf8(&self.query, r.end);
                s.min(e)..s.max(e)
            }
            None => self
                .marked_range
                .clone()
                .unwrap_or(self.query.len()..self.query.len()),
        };

        let clamped_start = target_utf8.start.min(self.query.len());
        let clamped_end = target_utf8.end.min(self.query.len());
        let was_expanded = self.is_expanded();
        self.query
            .replace_range(clamped_start..clamped_end, new_text);
        if new_text.is_empty() {
            self.marked_range = None;
        } else {
            self.marked_range = Some(clamped_start..(clamped_start + new_text.len()));
        }
        self.empty_subview_return_presses = 0;
        if self.query.is_empty() && self.active_view == ActiveView::Launcher {
            self.manually_expanded = false;
        }
        if !was_expanded && self.is_expanded() {
            self.stage_epoch = self.stage_epoch.wrapping_add(1);
        }
        self.refresh();
        self.sync_window_height(window, cx);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let base = if self.input_bounds.size.width > px(0.0) {
            self.input_bounds
        } else {
            element_bounds
        };
        Some(Bounds {
            origin: Point::new(base.origin.x + px(4.0), base.origin.y + px(8.0)),
            size: size(px(120.0), px(24.0)),
        })
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(utf8_to_utf16(&self.query, self.query.len()))
    }
}

impl Render for NookimWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let is_macos = cfg!(target_os = "macos");
        let font_family = if is_macos {
            ".SystemUIFont"
        } else {
            "Microsoft YaHei UI"
        };
        let mod_cap = if is_macos { "⌘" } else { "Ctrl" };

        let expanded = self.is_expanded();
        let has_query = !self.query.is_empty();
        let active_mod_count = self
            .modules
            .iter()
            .filter(|m| m.state == ModuleState::Active)
            .count();
        let footer_status: SharedString = self
            .status_hint
            .clone()
            .unwrap_or_else(|| match self.active_view {
                ActiveView::Clipboard => {
                    format!("剪贴板 · {} 条记录", self.clipboard_records.len())
                }
                ActiveView::Scratchpad => "草稿纸 · 纯本地多页签工作台（永不同步）".into(),
                ActiveView::Snippets => {
                    format!("常用语 · {} 条模板", self.snippet_items.len())
                }
                ActiveView::Stash => format!("暂存格 · {} 项", self.stash_items.len()),
                ActiveView::OcrTranslate => "本地识字与翻译 · 100% 离线推理".into(),
                ActiveView::PeerLink => "隔空传送与统一互联 · iroh 1.7".into(),
                _ => format!("设置 · 已启用 {active_mod_count}/{} 模块", self.modules.len()),
            })
            .into();

        let (primary_label, primary_icon): (SharedString, &'static str) = match self.active_view {
            ActiveView::Clipboard => ("回贴".into(), "icons/copy.svg"),
            _ => self
                .hits
                .get(self.selected)
                .map(|h| {
                    (
                        h.primary_action.label.clone().into(),
                        resolve_icon_path(&h.primary_action.icon),
                    )
                })
                .unwrap_or_else(|| ("打开".into(), "icons/external-link.svg")),
        };

        let (committed_prefix, marked_slice, committed_suffix) =
            if let Some(r) = &self.marked_range {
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

        let view_entity = cx.entity().clone();
        let focus_handle = self.focus_handle.clone();

        let ime_hook = canvas(
            move |bounds, _window, cx| {
                view_entity.update(cx, |this, _| {
                    this.input_bounds = bounds;
                });
                bounds
            },
            {
                let view_entity = cx.entity().clone();
                move |bounds, _, window, cx| {
                    window.handle_input(
                        &focus_handle,
                        ElementInputHandler::new(bounds, view_entity),
                        cx,
                    );
                }
            },
        )
        .absolute()
        .inset_0();

        let popover_actions = if self.action_menu_open {
            self.current_popover_actions()
        } else {
            Vec::new()
        };

        let placeholder = if self.recording_action_id.is_some() {
            "请按下组合键…"
        } else {
            match self.active_view {
                ActiveView::Settings => "设置",
                ActiveView::Clipboard => "筛选剪贴板…",
                ActiveView::Scratchpad => "草稿纸（直接输入编辑正文）",
                ActiveView::Snippets => "筛选常用语…",
                ActiveView::Stash => "筛选暂存格…",
                ActiveView::OcrTranslate => "输入待翻译文本并回车…",
                ActiveView::PeerLink => "隔空传送与互联",
                ActiveView::Launcher => "搜索…",
            }
        };

        let ambient_right: Option<SharedString> =
            if self.active_view == ActiveView::Launcher && !has_query && self.recording_action_id.is_none() {
                let temp = self.ambient_temp.lock().ok().and_then(|g| g.clone());
                let text = match (self.ambient_clock.is_empty(), temp) {
                    (false, Some(t_str)) => format!("{} · {}", self.ambient_clock, t_str),
                    (false, None) => self.ambient_clock.clone(),
                    (true, Some(t_str)) => t_str,
                    (true, None) => String::new(),
                };
                if text.is_empty() {
                    None
                } else {
                    Some(text.into())
                }
            } else {
                None
            };

        let target_card_height = self.desired_window_height();
        let stage_epoch = self.stage_epoch;
        let popover_epoch = self.popover_epoch;
        let show_epoch = self.show_epoch;
        let hide_epoch = self.hide_epoch;
        let is_hiding = self.is_hiding;
        let is_subview = self.active_view != ActiveView::Launcher;

        let card = div()
            .relative()
            .w_full()
            .flex()
            .flex_col()
            .when(!is_macos, |el| {
                el.rounded(px(12.0))
                    .border_1()
                    .border_color(t.window_border)
            })
            .overflow_hidden()
            .bg(t.window_bg)
            .text_color(t.text_primary)
            // BAND 1: 纯净无边框搜索顶栏（54px，可拖动）
            .child(
                div()
                    .h(px(COLLAPSED_HEIGHT))
                    .flex_shrink_0()
                    .px(px(16.0))
                    .when(expanded, |bar| bar.border_b_1().border_color(t.hairline))
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(if is_subview {
                        div()
                            .id("btn-back")
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(6.0))
                            .bg(t.keycap_bg)
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_view(ActiveView::Launcher, window, cx);
                            }))
                            .child(
                                svg()
                                    .path("icons/arrow-left.svg")
                                    .size(px(15.0))
                                    .text_color(t.text_primary),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .w(px(22.0))
                            .h(px(22.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path("brand/mark.svg")
                                    .size(px(19.0))
                                    .text_color(t.accent_metallic),
                            )
                            .into_any_element()
                    })
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(ime_hook)
                            .child(if has_query {
                                div()
                                    .flex()
                                    .items_center()
                                    .text_size(px(15.0))
                                    .text_color(t.text_primary)
                                    .child(SharedString::from(committed_prefix))
                                    .when_some(marked_slice, |el, marked| {
                                        el.child(
                                            div()
                                                .border_b_1()
                                                .border_color(t.accent_metallic)
                                                .text_color(t.accent_metallic)
                                                .child(SharedString::from(marked)),
                                        )
                                    })
                                    .child(SharedString::from(committed_suffix))
                                    .child(
                                        div()
                                            .ml(px(1.5))
                                            .w(px(1.5))
                                            .h(px(18.0))
                                            .bg(t.accent_metallic),
                                    )
                            } else {
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.0))
                                    .child(
                                        div()
                                            .w(px(1.5))
                                            .h(px(18.0))
                                            .bg(t.accent_metallic),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(15.0))
                                            .text_color(t.text_muted)
                                            .child(placeholder),
                                    )
                            }),
                    )
                    .when_some(ambient_right, |bar, info| {
                        bar.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .text_color(t.text_muted)
                                .child(info),
                        )
                    })
                    .when(has_query, |bar| {
                        bar.child(
                            div()
                                .id("btn-clear")
                                .w(px(24.0))
                                .h(px(24.0))
                                .rounded(px(6.0))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.query.clear();
                                    this.marked_range = None;
                                    this.empty_subview_return_presses = 0;
                                    if this.active_view == ActiveView::Launcher {
                                        this.manually_expanded = false;
                                    }
                                    window.notify_text_input_changed(&this.focus_handle);
                                    this.refresh();
                                    this.sync_window_height(window, cx);
                                    cx.notify();
                                }))
                                .child(
                                    svg()
                                        .path("icons/x.svg")
                                        .size(px(14.0))
                                        .text_color(t.text_muted),
                                ),
                        )
                    }),
            )
            // BAND 2 + BAND 3: 展开态显示
            .when(expanded, |root| {
                let stage_el = div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .min_h(px(0.0))
                    .child(match self.active_view {
                        ActiveView::Settings => self.render_settings_stage(cx),
                        ActiveView::Clipboard => self.render_clipboard_stage(cx),
                        ActiveView::Scratchpad => self.render_scratchpad_stage(cx),
                        ActiveView::Snippets => self.render_snippets_stage(cx),
                        ActiveView::Stash => self.render_stash_stage(cx),
                        ActiveView::OcrTranslate => self.render_ocr_translate_stage(cx),
                        ActiveView::PeerLink => self.render_peer_link_stage(cx),
                        ActiveView::Launcher => self.render_launcher_stage(cx).into_any_element(),
                    })
                    .with_animation(
                        ("nookim-stage-fade", stage_epoch),
                        NookimMotion::stage_fade_animation(),
                        |el, v| el.opacity(v),
                    );

                root.child(stage_el).child(
                    div()
                        .h(px(FOOTER_HEIGHT))
                        .flex_shrink_0()
                        .px(px(14.0))
                        .bg(t.footer_bg)
                        .border_t_1()
                        .border_color(t.hairline)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("footer-settings")
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let next = if this.active_view == ActiveView::Settings {
                                        ActiveView::Launcher
                                    } else {
                                        ActiveView::Settings
                                    };
                                    this.switch_view(next, window, cx);
                                }))
                                .child(
                                    svg()
                                        .path("icons/settings.svg")
                                        .size(px(14.0))
                                        .text_color(t.text_muted),
                                )
                                .child(
                                    div().text_xs().text_color(t.text_muted).child(footer_status),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .when(self.active_view != ActiveView::Settings, |bar| {
                                    bar.child(
                                        div()
                                            .id("footer-primary")
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.run_selected(window, cx);
                                            }))
                                            .child(
                                                svg()
                                                    .path(primary_icon)
                                                    .size(px(14.0))
                                                    .text_color(t.text_primary),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(t.text_primary)
                                                    .child(primary_label),
                                            )
                                            .child(self.render_keycap("↵", true)),
                                    )
                                    .child(div().text_xs().text_color(t.hairline).child("|"))
                                })
                                .child(
                                    div()
                                        .id("action-menu-trigger")
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.action_menu_open = !this.action_menu_open;
                                            if this.action_menu_open {
                                                this.popover_epoch =
                                                    this.popover_epoch.wrapping_add(1);
                                            }
                                            this.action_menu_index = 0;
                                            this.sync_window_height(window, cx);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(t.text_muted)
                                                .child("更多动作"),
                                        )
                                        .child(self.render_keycap(mod_cap, false))
                                        .child(self.render_keycap("K", false)),
                                ),
                        ),
                )
            })
            // 动作菜单弹层（Ctrl+K / ⌘K 上浮淡入 + 独占焦点）
            .when(self.action_menu_open, |root| {
                root.child(
                    div()
                        .absolute()
                        .right(px(12.0))
                        .bottom(px(42.0))
                        .w(px(254.0))
                        .p(px(5.0))
                        .rounded(px(10.0))
                        .bg(t.footer_bg)
                        .border_1()
                        .border_color(t.window_border)
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .children(popover_actions.into_iter().enumerate().map(|(idx, item)| {
                            let is_sel = idx == self.action_menu_index;
                            let kind = item.kind;
                            div()
                                .id(("popover-act", idx))
                                .h(px(32.0))
                                .px(px(8.0))
                                .rounded(px(6.0))
                                .bg(if is_sel {
                                    t.selected_bg
                                } else {
                                    gpui::rgba(0x00000000)
                                })
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_xs()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.run_popover_action(kind.clone(), window, cx);
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            svg()
                                                .path(item.icon_path)
                                                .size(px(14.0))
                                                .text_color(if is_sel {
                                                    t.accent_metallic
                                                } else {
                                                    t.text_muted
                                                }),
                                        )
                                        .child(div().text_color(t.text_primary).child(item.label)),
                                )
                                .child(div().text_color(t.text_muted).child(item.hint))
                        }))
                        .with_animation(
                            ("nookim-popover", popover_epoch),
                            NookimMotion::popover_animation(),
                            |el, v| el.opacity(v).bottom(px(36.0 + 6.0 * v)),
                        ),
                )
            });

        let animated_shell = if is_macos {
            div()
                .size_full()
                .child(card.h_full())
                .into_any_element()
        } else {
            let card = card.with_spring(
                "nookim-panel-height",
                NookimMotion::height_spring(target_card_height),
                |el, h| el.h(h),
            );
            if is_hiding {
                div()
                    .w_full()
                    .child(card)
                    .with_animation(
                        ("nookim-exit", hide_epoch),
                        NookimMotion::exit_animation(),
                        |el, v| el.opacity(1.0 - v).mt(px(v * 6.0)),
                    )
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .child(card)
                    .with_animation(
                        ("nookim-appear", show_epoch),
                        NookimMotion::enter_animation(),
                        |el, v| el.opacity(v).mt(px((1.0 - v) * 6.0)),
                    )
                    .into_any_element()
            }
        };

        div()
            .track_focus(&self.focus_handle)
            .font_family(font_family)
            .size_full()
            .flex()
            .flex_col()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(animated_shell)
    }
}

fn keystroke_to_hotkey_spec(ks: &gpui::Keystroke) -> Option<HotkeySpec> {
    let mut modifiers = Vec::new();
    if ks.modifiers.control {
        modifiers.push(HotkeyModifier::Ctrl);
    }
    if ks.modifiers.alt {
        modifiers.push(HotkeyModifier::Alt);
    }
    if ks.modifiers.shift {
        modifiers.push(HotkeyModifier::Shift);
    }
    if ks.modifiers.platform {
        modifiers.push(HotkeyModifier::Meta);
    }
    let raw_key = ks.key.trim();
    if raw_key.is_empty()
        || matches!(
            raw_key.to_ascii_lowercase().as_str(),
            "control" | "alt" | "shift" | "meta" | "super" | "command"
        )
    {
        return None;
    }

    let is_function_key = {
        let lower = raw_key.to_ascii_lowercase();
        lower.starts_with('f') && lower.len() >= 2 && lower[1..].chars().all(|c| c.is_ascii_digit())
    };
    if modifiers.is_empty() && !is_function_key {
        return None;
    }

    let combined = if modifiers.is_empty() {
        raw_key.to_string()
    } else {
        format!(
            "{}+{}",
            modifiers
                .iter()
                .map(|m| m.canonical_label())
                .collect::<Vec<_>>()
                .join("+"),
            raw_key
        )
    };
    HotkeySpec::parse(&combined)
}

fn extract_raw_window_id(window: &Window) -> Option<isize> {
    let handle = <Window as HasWindowHandle>::window_handle(window).ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
        RawWindowHandle::AppKit(appkit) => Some(appkit.ns_view.as_ptr() as isize),
        _ => None,
    }
}

fn initial_top_mid_bounds(cx: &App) -> Bounds<Pixels> {
    let target_size = size(px(WINDOW_WIDTH), px(COLLAPSED_HEIGHT + HWND_MOTION_MARGIN));
    if let Some(display) = cx.primary_display() {
        let db = display.bounds();
        let x = db.origin.x + (db.size.width - target_size.width) * 0.5;
        let top_offset = (db.size.height * 0.18).max(px(64.0));
        let y = db.origin.y + top_offset;
        Bounds::new(Point::new(x, y), target_size)
    } else {
        Bounds::centered(None, target_size, cx)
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

pub fn run_shell(runtime: ShellRuntime) {
    let runtime = Arc::new(runtime);
    gpui_platform::application()
        .with_assets(NookimAssets)
        .run(move |cx: &mut App| {
            #[cfg(target_os = "macos")]
            cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
            cx.activate(true);
            let bounds = initial_top_mid_bounds(cx);
            let options = WindowOptions {
                kind: WindowKind::PopUp,
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: None,
                window_background: if cfg!(target_os = "macos") {
                    WindowBackgroundAppearance::Opaque
                } else {
                    WindowBackgroundAppearance::Transparent
                },
                is_movable: true,
                is_resizable: false,
                is_minimizable: false,
                focus: true,
                show: true,
                ..Default::default()
            };

            let rt = runtime.clone();
            cx.open_window(options, move |window, cx| {
                let focus_handle = cx.focus_handle();
                window.focus(&focus_handle, cx);
                window.activate_window();
                cx.new(|cx| NookimWindow::new(rt, focus_handle, window, cx))
            })
            .detach();
            cx.activate(true);
        });
}
