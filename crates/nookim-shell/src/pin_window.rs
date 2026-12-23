use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, CursorStyle, FocusHandle, Focusable,
    ImageSource, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    ObjectFit, ParentElement, Render, RenderImage, ScrollDelta, ScrollEvent,
    StatefulInteractiveElement, Styled, StyledImage, Subscription, WeakEntity, Window,
    WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, img, point, px,
    rgba, size, svg,
};
use image::{Frame, RgbaImage};
use nookim_platform::capture::CroppedCapture;
use nookim_platform::{
    copy_image_to_clipboard, hide_pin_toolbar, nudge_native_window, position_native_window_exact,
    set_native_window_opacity, show_pin_toolbar,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use smallvec::smallvec;

const TOOLBAR_W: f32 = 218.0;
const TOOLBAR_H: f32 = 28.0;
const SHOW_DELAY: Duration = Duration::from_millis(140);
const HIDE_DELAY: Duration = Duration::from_millis(320);
const TOAST_DURATION: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy)]
struct ToolbarLink {
    raw_id: isize,
    window: AnyWindowHandle,
}

/// 桌面置顶钉图浮窗：0px 纯直角零遮挡，整图原生拖拽；操作栏为独立子窗口挂在钉图外侧，
/// 悬停意图延迟显示 + 离开宽限隐藏，彻底消除移入移出闪烁。
pub struct PinWindow {
    focus_handle: FocusHandle,
    raw_window_id: Option<isize>,
    capture: Arc<CroppedCapture>,
    render_image: Arc<RenderImage>,
    base_width_logical: f32,
    base_height_logical: f32,
    zoom: f32,
    opacity: f32,
    context_menu_open: bool,
    toast: Option<String>,
    toast_gen: u64,
    toolbar: Option<ToolbarLink>,
    pin_hovered: bool,
    toolbar_hovered: bool,
    toolbar_visible: bool,
    hover_gen: u64,
}

impl PinWindow {
    fn new(
        focus_handle: FocusHandle,
        raw_window_id: Option<isize>,
        capture: CroppedCapture,
        render_image: Arc<RenderImage>,
        scale_factor: f32,
    ) -> Self {
        let scale = scale_factor.max(1.0);
        let base_w = (capture.width as f32 / scale).max(48.0);
        let base_h = (capture.height as f32 / scale).max(48.0);
        Self {
            focus_handle,
            raw_window_id,
            capture: Arc::new(capture),
            render_image,
            base_width_logical: base_w,
            base_height_logical: base_h,
            zoom: 1.0,
            opacity: 1.0,
            context_menu_open: false,
            toast: None,
            toast_gen: 0,
            toolbar: None,
            pin_hovered: false,
            toolbar_hovered: false,
            toolbar_visible: false,
            hover_gen: 0,
        }
    }

    fn status_text(&self) -> String {
        let zoom_pct = (self.zoom * 100.0).round() as i32;
        let opacity_pct = (self.opacity * 100.0).round() as i32;
        if opacity_pct < 100 {
            format!("{zoom_pct}% · {opacity_pct}%")
        } else {
            format!("{zoom_pct}%")
        }
    }

    fn wants_toolbar(&self) -> bool {
        (self.pin_hovered || self.toolbar_hovered) && !self.context_menu_open
    }

    fn show_toolbar_now(&mut self) {
        if let (Some(pin_id), Some(link)) = (self.raw_window_id, self.toolbar) {
            show_pin_toolbar(pin_id, link.raw_id, TOOLBAR_W, TOOLBAR_H);
            self.toolbar_visible = true;
        }
    }

    fn hide_toolbar_now(&mut self) {
        if let (Some(pin_id), Some(link)) = (self.raw_window_id, self.toolbar) {
            hide_pin_toolbar(pin_id, link.raw_id);
        }
        self.toolbar_visible = false;
    }

    /// 悬停意图判定：移入延迟 140ms 才显示（快速划过不弹），移出宽限 320ms 才隐藏（跨越间隙不闪）。
    fn refresh_toolbar_visibility(&mut self, cx: &mut Context<Self>) {
        self.hover_gen = self.hover_gen.wrapping_add(1);
        let token = self.hover_gen;
        let want = self.wants_toolbar();
        if want == self.toolbar_visible {
            return;
        }
        let delay = if want { SHOW_DELAY } else { HIDE_DELAY };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |pin, _cx| {
                if pin.hover_gen != token {
                    return;
                }
                let want_now = pin.wants_toolbar();
                if want_now && !pin.toolbar_visible {
                    pin.show_toolbar_now();
                } else if !want_now && pin.toolbar_visible {
                    pin.hide_toolbar_now();
                }
            });
        })
        .detach();
    }

    pub(crate) fn set_toolbar_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.toolbar_hovered != hovered {
            self.toolbar_hovered = hovered;
            self.refresh_toolbar_visibility(cx);
        }
    }

    fn flash(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(msg.into());
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let token = self.toast_gen;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(TOAST_DURATION).await;
            let _ = this.update(cx, |pin, cx| {
                if pin.toast_gen == token {
                    pin.toast = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn close_and_release(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(link) = self.toolbar.take() {
            if let Some(pin_id) = self.raw_window_id {
                hide_pin_toolbar(pin_id, link.raw_id);
            }
            cx.defer(move |cx| {
                let _ = link.window.update(cx, |_, w, _| w.remove_window());
            });
        }
        let _ = window.drop_image(self.render_image.clone());
        window.remove_window();
    }

    fn apply_zoom(&mut self, next_zoom: f32, window: &mut Window, cx: &mut Context<Self>) {
        let clamped = next_zoom.clamp(0.3, 4.0);
        if (clamped - self.zoom).abs() < 0.005 {
            return;
        }
        self.zoom = clamped;
        let w = (self.base_width_logical * self.zoom).round().max(48.0);
        let h = (self.base_height_logical * self.zoom).round().max(48.0);
        window.resize(size(px(w), px(h)));
        if self.toolbar_visible {
            self.show_toolbar_now();
        }
        let label = self.status_text();
        self.flash(label, cx);
    }

    fn apply_opacity(&mut self, next_opacity: f32, cx: &mut Context<Self>) {
        let clamped = next_opacity.clamp(0.25, 1.0);
        if (clamped - self.opacity).abs() < 0.005 {
            return;
        }
        self.opacity = clamped;
        if let Some(id) = self.raw_window_id {
            set_native_window_opacity(id, self.opacity);
        }
        let label = self.status_text();
        self.flash(label, cx);
    }

    fn reset_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.opacity = 1.0;
        self.context_menu_open = false;
        let w = self.base_width_logical.round().max(48.0);
        let h = self.base_height_logical.round().max(48.0);
        window.resize(size(px(w), px(h)));
        if let Some(id) = self.raw_window_id {
            set_native_window_opacity(id, 1.0);
        }
        if self.toolbar_visible {
            self.show_toolbar_now();
        }
        self.flash("已重置", cx);
    }

    pub(crate) fn ocr_or_translate_pinned(&mut self, auto_translate: bool, cx: &mut Context<Self>) {
        self.context_menu_open = false;
        if let Ok(png) = nookim_platform::capture::encode_rgba_to_png(
            self.capture.width,
            self.capture.height,
            &self.capture.rgba,
        ) {
            crate::ocr_translate_view::push_shell_image_request(png, auto_translate);
            self.flash(if auto_translate { "已送去翻译" } else { "已送去识字" }, cx);
        } else {
            self.flash("编码失败", cx);
        }
    }

    pub(crate) fn copy_pinned(&mut self, cx: &mut Context<Self>) {
        self.context_menu_open = false;
        match copy_image_to_clipboard(self.capture.width, self.capture.height, &self.capture.rgba) {
            Ok(()) => self.flash("已复制", cx),
            Err(_) => self.flash("复制失败", cx),
        }
    }

    pub(crate) fn save_pinned(&mut self, cx: &mut Context<Self>) {
        self.context_menu_open = false;
        match self.capture.save_png_to_default_dir() {
            Ok(_) => self.flash("已保存", cx),
            Err(_) => self.flash("保存失败", cx),
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &ScrollEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let delta_y = match event.delta {
            ScrollDelta::Lines(pt) => pt.y,
            ScrollDelta::Pixels(pt) => f32::from(pt.y) / 40.0,
        };
        if delta_y.abs() < 0.01 {
            return;
        }
        if event.modifiers.shift {
            let step = if delta_y > 0.0 { 0.08 } else { -0.08 };
            self.apply_opacity(self.opacity + step, cx);
        } else {
            let step = if delta_y > 0.0 { 0.1 } else { -0.1 };
            self.apply_zoom(self.zoom + step, window, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let step = if event.keystroke.modifiers.shift {
            10.0
        } else {
            1.0
        };
        match key {
            "escape" => {
                if self.context_menu_open {
                    self.context_menu_open = false;
                    self.refresh_toolbar_visibility(cx);
                    cx.notify();
                } else {
                    self.close_and_release(window, cx);
                }
            }
            "0" => self.reset_view(window, cx),
            "=" | "+" => self.apply_zoom(self.zoom + 0.15, window, cx),
            "-" => self.apply_zoom(self.zoom - 0.15, window, cx),
            "c" if ctrl => self.copy_pinned(cx),
            "s" if ctrl => self.save_pinned(cx),
            "up" | "down" | "left" | "right" => {
                if let Some(id) = self.raw_window_id {
                    let (dx, dy) = match key {
                        "up" => (0.0, -step),
                        "down" => (0.0, step),
                        "left" => (-step, 0.0),
                        _ => (step, 0.0),
                    };
                    nudge_native_window(id, dx, dy);
                }
            }
            _ => {}
        }
    }

    fn on_left_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.context_menu_open {
            self.context_menu_open = false;
            self.refresh_toolbar_visibility(cx);
            cx.notify();
            return;
        }
        if event.click_count >= 2 {
            self.close_and_release(window, cx);
            return;
        }
        window.start_window_move();
    }

    fn on_right_mouse_down(
        &mut self,
        _event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.context_menu_open = !self.context_menu_open;
        self.refresh_toolbar_visibility(cx);
        cx.notify();
    }
}

impl Focusable for PinWindow {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PinWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let copy_hint = if cfg!(target_os = "macos") { "⌘C" } else { "Ctrl+C" };
        let save_hint = if cfg!(target_os = "macos") { "⌘S" } else { "Ctrl+S" };

        let mut root = div()
            .id("nookim-pin-root")
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(rgba(0x000000ff))
            .cursor(CursorStyle::OpenHand)
            .on_hover(cx.listener(|this, &hovered, _window, cx| {
                if this.pin_hovered != hovered {
                    this.pin_hovered = hovered;
                    this.refresh_toolbar_visibility(cx);
                }
            }))
            .on_scroll(cx.listener(Self::on_scroll_wheel))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_left_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_right_mouse_down))
            .child(
                img(ImageSource::Render(self.render_image.clone()))
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            );

        if self.context_menu_open {
            root = root.child(
                div()
                    .absolute()
                    .top(px(6.0))
                    .left(px(6.0))
                    .w(px(142.0))
                    .p(px(4.0))
                    .rounded(px(7.0))
                    .bg(rgba(0x11151df5))
                    .border_1()
                    .border_color(rgba(0xe2e8f02c))
                    .cursor_default()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_this, _ev, _w, cx| {
                            cx.stop_propagation();
                        }),
                    )
                    .child(pin_menu_row(
                        "pm-copy",
                        "复制图片",
                        copy_hint,
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.copy_pinned(cx);
                            this.refresh_toolbar_visibility(cx);
                        }),
                    ))
                    .child(pin_menu_row(
                        "pm-save",
                        "保存图片",
                        save_hint,
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            this.save_pinned(cx);
                            this.refresh_toolbar_visibility(cx);
                        }),
                    ))
                    .child(pin_menu_row(
                        "pm-reset",
                        "重置 100%",
                        "0",
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.reset_view(window, cx);
                            this.refresh_toolbar_visibility(cx);
                        }),
                    ))
                    .child(pin_menu_row(
                        "pm-close",
                        "关闭钉图",
                        "Esc",
                        cx.listener(|this, _ev, window, cx| {
                            cx.stop_propagation();
                            this.close_and_release(window, cx);
                        }),
                    )),
            );
        }

        root
    }
}

/// 钉图外置操作栏（独立子窗口，随钉图拖动；读取钉图状态展示缩放/透明度/操作反馈）。
pub struct PinToolbar {
    pin: WeakEntity<PinWindow>,
    pin_window: AnyWindowHandle,
    hovered_tip: Option<&'static str>,
    _observe_pin: Subscription,
}

impl PinToolbar {
    fn tool_btn(
        &self,
        id: &'static str,
        icon_path: &'static str,
        tip: &'static str,
        danger: bool,
        on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .id(id)
            .flex()
            .items_center()
            .justify_center()
            .w(px(22.0))
            .h(px(22.0))
            .rounded(px(5.0))
            .cursor_pointer()
            .hover(move |s| {
                s.bg(if danger {
                    rgba(0xef444455)
                } else {
                    rgba(0xffffff22)
                })
            })
            .on_hover(cx.listener(move |this, &hovered, _w, cx| {
                if hovered {
                    if this.hovered_tip != Some(tip) {
                        this.hovered_tip = Some(tip);
                        cx.notify();
                    }
                } else if this.hovered_tip == Some(tip) {
                    this.hovered_tip = None;
                    cx.notify();
                }
            }))
            .on_mouse_down(MouseButton::Left, on_click)
            .child(
                svg()
                    .path(icon_path)
                    .w(px(13.0))
                    .h(px(13.0))
                    .text_color(rgba(0xf1f5f9ff)),
            )
    }
}

impl Render for PinToolbar {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let font_family = if cfg!(target_os = "macos") {
            ".SystemUIFont"
        } else {
            "Microsoft YaHei UI"
        };
        let label: String = match self.hovered_tip {
            Some(tip) => tip.to_string(),
            None => self
                .pin
                .upgrade()
                .map(|pin| {
                    let pin = pin.read(cx);
                    pin.toast.clone().unwrap_or_else(|| pin.status_text())
                })
                .unwrap_or_default(),
        };
        let (copy_tip, save_tip) = if cfg!(target_os = "macos") {
            ("复制 ⌘C", "保存 ⌘S")
        } else {
            ("复制 Ctrl+C", "保存 Ctrl+S")
        };

        div()
            .id("nookim-pin-toolbar")
            .size_full()
            .font_family(font_family)
            .flex()
            .items_center()
            .gap(px(2.0))
            .px(px(4.0))
            .bg(rgba(0x10141cf7))
            .cursor_default()
            .on_hover(cx.listener(|this, &hovered, _w, cx| {
                if let Some(pin) = this.pin.upgrade() {
                    pin.update(cx, |pin, cx| pin.set_toolbar_hovered(hovered, cx));
                }
            }))
            .child(
                div()
                    .w(px(64.0))
                    .px(px(5.0))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(10.5))
                    .text_color(rgba(0xcbd5e1ff))
                    .child(label),
            )
            .child(div().w(px(1.0)).h(px(14.0)).mx(px(2.0)).bg(rgba(0xe2e8f024)))
            .child(
                div()
                    .id("pin-tb-ocr")
                    .px(px(5.0))
                    .h(px(22.0))
                    .rounded(px(4.5))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(rgba(0xe2e8f0ff))
                    .hover(|s| s.bg(rgba(0xffffff1a)))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            if let Some(pin) = this.pin.upgrade() {
                                pin.update(cx, |pin, cx| pin.ocr_or_translate_pinned(false, cx));
                            }
                        }),
                    )
                    .child("识字"),
            )
            .child(
                div()
                    .id("pin-tb-tr")
                    .px(px(5.0))
                    .h(px(22.0))
                    .rounded(px(4.5))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(rgba(0x93c5fdff))
                    .hover(|s| s.bg(rgba(0xffffff1a)))
                    .cursor_pointer()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _ev, _w, cx| {
                            cx.stop_propagation();
                            if let Some(pin) = this.pin.upgrade() {
                                pin.update(cx, |pin, cx| pin.ocr_or_translate_pinned(true, cx));
                            }
                        }),
                    )
                    .child("译"),
            )
            .child(self.tool_btn(
                "pin-tb-copy",
                "icons/copy.svg",
                copy_tip,
                false,
                cx.listener(|this, _ev, _w, cx| {
                    cx.stop_propagation();
                    if let Some(pin) = this.pin.upgrade() {
                        pin.update(cx, |pin, cx| pin.copy_pinned(cx));
                    }
                }),
                cx,
            ))
            .child(self.tool_btn(
                "pin-tb-save",
                "icons/save.svg",
                save_tip,
                false,
                cx.listener(|this, _ev, _w, cx| {
                    cx.stop_propagation();
                    if let Some(pin) = this.pin.upgrade() {
                        pin.update(cx, |pin, cx| pin.save_pinned(cx));
                    }
                }),
                cx,
            ))
            .child(self.tool_btn(
                "pin-tb-close",
                "icons/x.svg",
                "关闭 Esc",
                true,
                cx.listener(|this, _ev, _w, cx| {
                    cx.stop_propagation();
                    let pin = this.pin.clone();
                    let pin_window = this.pin_window;
                    cx.defer(move |cx| {
                        let _ = pin_window.update(cx, |_, window, cx| {
                            if let Some(pin) = pin.upgrade() {
                                pin.update(cx, |pin, cx| pin.close_and_release(window, cx));
                            }
                        });
                    });
                }),
                cx,
            ))
    }
}

fn pin_menu_row(
    id: &'static str,
    label: &'static str,
    hint: &'static str,
    on_click: impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .px(px(7.0))
        .h(px(24.0))
        .rounded(px(4.5))
        .cursor_pointer()
        .text_size(px(11.0))
        .hover(|s| s.bg(rgba(0xffffff1a)))
        .on_mouse_down(MouseButton::Left, on_click)
        .child(div().text_color(rgba(0xf1f5f9ff)).child(label))
        .child(div().text_color(rgba(0x94a3b8ff)).child(hint))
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

fn open_pin_toolbar(pin: WeakEntity<PinWindow>, pin_window: AnyWindowHandle, cx: &mut App) {
    let Some(pin_entity) = pin.upgrade() else {
        return;
    };
    let options = WindowOptions {
        kind: WindowKind::PopUp,
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            point(px(0.0), px(0.0)),
            size(px(TOOLBAR_W), px(TOOLBAR_H)),
        ))),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Opaque,
        focus: false,
        show: false,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };
    cx.open_window(options, move |window, cx| {
        let raw_id = raw_window_id_of(window);
        let toolbar_window = Window::window_handle(window);
        let toolbar = cx.new(|cx| {
            let sub = cx.observe(&pin_entity, |_this, _pin, cx| cx.notify());
            PinToolbar {
                pin: pin_entity.downgrade(),
                pin_window,
                hovered_tip: None,
                _observe_pin: sub,
            }
        });
        if let Some(raw_id) = raw_id {
            pin_entity.update(cx, |pin, cx| {
                pin.toolbar = Some(ToolbarLink {
                    raw_id,
                    window: toolbar_window,
                });
                if pin.wants_toolbar() {
                    pin.refresh_toolbar_visibility(cx);
                }
            });
        }
        toolbar
    })
    .detach();
}

/// 打开一个独立的置顶桌面钉图窗口（0px 纯直角无边框，原地贴合截屏选区，整图可拖拽、可缩放与调节透明度）。
pub fn open_pin_window(
    capture: CroppedCapture,
    physical_x: i32,
    physical_y: i32,
    scale_factor: f32,
    cx: &mut App,
) -> Result<(), String> {
    let bgra = capture.to_bgra_pixels();
    let buf = RgbaImage::from_raw(capture.width, capture.height, bgra)
        .ok_or_else(|| "构建钉图 GPU 缓冲失败".to_string())?;
    let render_image = Arc::new(RenderImage::new(smallvec![Frame::new(buf)]));

    let scale = scale_factor.max(1.0);
    let logical_w = (capture.width as f32 / scale).round().max(48.0);
    let logical_h = (capture.height as f32 / scale).round().max(48.0);
    let phys_w = capture.width as i32;
    let phys_h = capture.height as i32;

    let bounds = Bounds::new(
        point(px(physical_x as f32 / scale), px(physical_y as f32 / scale)),
        size(px(logical_w), px(logical_h)),
    );

    let options = WindowOptions {
        kind: WindowKind::PopUp,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        window_background: WindowBackgroundAppearance::Opaque,
        focus: true,
        show: !cfg!(target_os = "macos"),
        is_movable: true,
        is_resizable: true,
        ..Default::default()
    };

    cx.open_window(options, move |window, cx| {
        let raw_id = raw_window_id_of(window);
        if let Some(id) = raw_id {
            position_native_window_exact(id, physical_x, physical_y, phys_w, phys_h, true);
        }
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let pin = cx.new(|_| PinWindow::new(focus_handle, raw_id, capture, render_image, scale));
        let weak_pin = pin.downgrade();
        let pin_window = Window::window_handle(window);
        cx.defer(move |cx| open_pin_toolbar(weak_pin, pin_window, cx));
        pin
    })
    .detach();

    Ok(())
}
