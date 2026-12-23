use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};

use dispatch2::DispatchQueue;
use nookim_sdk::{HotkeyModifier, HotkeySpec, TrayState};
use objc2::declare::ClassBuilder;
use objc2::runtime::{AnyClass, AnyObject, Bool, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::{NSSize, NSString};

use crate::macos::snapshot_frontmost_macos;
use crate::{HotkeyStartupStatus, PlatformEvent};

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct EventTypeSpec {
    event_class: u32,
    event_kind: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
struct EventHotKeyID {
    signature: u32,
    id: u32,
}

type EventHandlerCallRef = *mut c_void;
type EventRef = *mut c_void;
type EventHandlerUPP =
    Option<unsafe extern "C" fn(EventHandlerCallRef, EventRef, *mut c_void) -> i32>;

#[link(name = "Carbon", kind = "framework")]
unsafe extern "C" {
    fn GetApplicationEventTarget() -> *mut c_void;
    fn InstallEventHandler(
        in_target: *mut c_void,
        in_handler: EventHandlerUPP,
        in_num_types: u32,
        in_list: *const EventTypeSpec,
        in_user_data: *mut c_void,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn RegisterEventHotKey(
        in_hot_key_code: u32,
        in_hot_key_modifiers: u32,
        in_hot_key_id: EventHotKeyID,
        in_target: *mut c_void,
        in_options: u32,
        out_ref: *mut *mut c_void,
    ) -> i32;
    fn UnregisterEventHotKey(in_hot_key: *mut c_void) -> i32;
    fn GetEventParameter(
        in_event: EventRef,
        in_name: u32,
        in_desired_type: u32,
        out_actual_type: *mut u32,
        in_buffer_size: u32,
        out_actual_size: *mut u32,
        out_data: *mut c_void,
    ) -> i32;
}

const EVENT_CLASS_KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const EVENT_HOTKEY_PRESSED: u32 = 5;
const EVENT_PARAM_DIRECT_OBJECT: u32 = u32::from_be_bytes(*b"----");
const TYPE_EVENT_HOTKEY_ID: u32 = u32::from_be_bytes(*b"hkid");
const HOTKEY_SIGNATURE: u32 = u32::from_be_bytes(*b"NOOK");
const EVENT_HOTKEY_EXISTS_ERR: i32 = -9878;

const CARBON_CMD_KEY: u32 = 1 << 8;
const CARBON_SHIFT_KEY: u32 = 1 << 9;
const CARBON_OPTION_KEY: u32 = 1 << 11;
const CARBON_CONTROL_KEY: u32 = 1 << 12;

const HOTKEY_ID_LAUNCHER: u32 = 1;
const HOTKEY_ID_SCREENSHOT: u32 = 2;
const HOTKEY_ID_CLIPBOARD: u32 = 3;

const MENU_TAG_TOGGLE: isize = 1;
const MENU_TAG_CLIPBOARD: isize = 2;
const MENU_TAG_SCREENSHOT: isize = 3;
const MENU_TAG_SETTINGS: isize = 4;
const MENU_TAG_QUIT: isize = 9;

const NS_EVENT_MOD_SHIFT: usize = 1 << 17;
const NS_EVENT_MOD_CONTROL: usize = 1 << 18;
const NS_EVENT_MOD_OPTION: usize = 1 << 19;
const NS_EVENT_MOD_COMMAND: usize = 1 << 20;

struct SendPtr(*mut c_void);
// SAFETY: Carbon EventHotKeyRef 与 AppKit NSStatusItem / NSMenuItem 仅在主线程访问和修改。
unsafe impl Send for SendPtr {}

struct MacDaemonGlobal {
    tx: mpsc::Sender<PlatformEvent>,
    launcher_ref: Mutex<SendPtr>,
    screenshot_ref: Mutex<SendPtr>,
    clipboard_ref: Mutex<SendPtr>,
    action_hotkeys: Mutex<std::collections::HashMap<String, (u32, SendPtr)>>,
    next_action_slot: std::sync::atomic::AtomicU32,
    status_item: Mutex<SendPtr>,
    menu_target: Mutex<SendPtr>,
    menu_item_launcher: Mutex<SendPtr>,
    menu_item_clipboard: Mutex<SendPtr>,
    menu_item_screenshot: Mutex<SendPtr>,
}

static MAC_DAEMON: OnceLock<Arc<MacDaemonGlobal>> = OnceLock::new();

#[derive(Clone)]
pub struct MacDaemonController;

impl MacDaemonController {
    pub fn rebind_launcher_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        rebind_slot_on_main(HOTKEY_ID_LAUNCHER, spec.cloned())
    }

    pub fn rebind_screenshot_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        rebind_slot_on_main(HOTKEY_ID_SCREENSHOT, spec.cloned())
    }

    pub fn rebind_clipboard_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        rebind_slot_on_main(HOTKEY_ID_CLIPBOARD, spec.cloned())
    }

    pub fn rebind_action_hotkey(
        &self,
        action_id: &str,
        spec: Option<&HotkeySpec>,
    ) -> HotkeyStartupStatus {
        if is_on_main_thread() {
            return perform_action_rebind_on_main(action_id.to_string(), spec.cloned());
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let job = Box::new(ActionRebindJob {
            action_id: action_id.to_string(),
            spec: spec.cloned(),
            reply: reply_tx,
        });
        // SAFETY: Box::into_raw 在 run_action_rebind_on_main 中唯一消费并释放。
        unsafe {
            DispatchQueue::main()
                .exec_async_f(Box::into_raw(job).cast::<c_void>(), run_action_rebind_on_main);
        }
        reply_rx
            .recv_timeout(std::time::Duration::from_millis(400))
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: Some("macOS 主线程动态热键重绑超时".into()),
            })
    }

    pub fn set_tray_state(&self, state: TrayState, tooltip: &str) {
        let tip = tooltip.to_string();
        let job = Box::new((state, tip));
        // SAFETY: Box::into_raw 在 update_tray_on_main 中唯一消费并释放。
        unsafe {
            DispatchQueue::main()
                .exec_async_f(Box::into_raw(job).cast::<c_void>(), update_tray_on_main);
        }
    }

    pub fn shutdown(&self) {
        // SAFETY: 主线程清理热键与菜单栏图标。
        unsafe {
            DispatchQueue::main().exec_async_f(null_mut(), shutdown_on_main);
        }
    }
}

pub fn start_macos_daemon(
    primary_hotkey: Option<&HotkeySpec>,
    fallback_hotkey: Option<&HotkeySpec>,
    screenshot_hotkey: Option<&HotkeySpec>,
    clipboard_hotkey: Option<&HotkeySpec>,
) -> (
    mpsc::Receiver<PlatformEvent>,
    HotkeyStartupStatus,
    HotkeyStartupStatus,
    HotkeyStartupStatus,
    MacDaemonController,
) {
    let (tx, rx) = mpsc::channel();

    let global = MAC_DAEMON
        .get_or_init(|| {
            let g = Arc::new(MacDaemonGlobal {
                tx,
                launcher_ref: Mutex::new(SendPtr(null_mut())),
                screenshot_ref: Mutex::new(SendPtr(null_mut())),
                clipboard_ref: Mutex::new(SendPtr(null_mut())),
                action_hotkeys: Mutex::new(std::collections::HashMap::new()),
                next_action_slot: std::sync::atomic::AtomicU32::new(100),
                status_item: Mutex::new(SendPtr(null_mut())),
                menu_target: Mutex::new(SendPtr(null_mut())),
                menu_item_launcher: Mutex::new(SendPtr(null_mut())),
                menu_item_clipboard: Mutex::new(SendPtr(null_mut())),
                menu_item_screenshot: Mutex::new(SendPtr(null_mut())),
            });
            install_carbon_handler();
            g
        })
        .clone();

    let default_alt_space = HotkeySpec::parse("Alt+Space");
    let launcher_fallbacks: Vec<&HotkeySpec> = [default_alt_space.as_ref(), fallback_hotkey]
        .into_iter()
        .flatten()
        .collect();
    let (launcher_ref, launcher_active_spec, launcher_status) = register_with_fallbacks(
        HOTKEY_ID_LAUNCHER,
        primary_hotkey,
        &launcher_fallbacks,
        "可能被系统聚焦 Spotlight 占用",
    );
    if let Ok(mut guard) = global.launcher_ref.lock() {
        *guard = SendPtr(launcher_ref);
    }

    let shot_fallback = HotkeySpec::parse("Ctrl+Shift+A");
    let shot_fallbacks: Vec<&HotkeySpec> = [shot_fallback.as_ref()].into_iter().flatten().collect();
    let (shot_ref, screenshot_active_spec, screenshot_status) = register_with_fallbacks(
        HOTKEY_ID_SCREENSHOT,
        screenshot_hotkey,
        &shot_fallbacks,
        "可能被外部截图工具占用",
    );
    if let Ok(mut guard) = global.screenshot_ref.lock() {
        *guard = SendPtr(shot_ref);
    }

    let clip_fallback = HotkeySpec::parse("Meta+Shift+V");
    let clip_fallbacks: Vec<&HotkeySpec> = [clip_fallback.as_ref()].into_iter().flatten().collect();
    let (clip_ref, clipboard_active_spec, clipboard_status) = register_with_fallbacks(
        HOTKEY_ID_CLIPBOARD,
        clipboard_hotkey,
        &clip_fallbacks,
        "已被其他应用占用",
    );
    if let Ok(mut guard) = global.clipboard_ref.lock() {
        *guard = SendPtr(clip_ref);
    }

    let init_specs = Box::new((
        launcher_active_spec,
        clipboard_active_spec,
        screenshot_active_spec,
    ));
    // SAFETY: 投递到主队列：待 gpui_platform::application().run 启动 NSApplication 事件循环后立即挂载顶部菜单栏图标。
    unsafe {
        DispatchQueue::main().exec_async_f(
            Box::into_raw(init_specs).cast::<c_void>(),
            init_status_item_on_main,
        );
    }

    (
        rx,
        launcher_status,
        screenshot_status,
        clipboard_status,
        MacDaemonController,
    )
}

fn install_carbon_handler() {
    let spec = EventTypeSpec {
        event_class: EVENT_CLASS_KEYBOARD,
        event_kind: EVENT_HOTKEY_PRESSED,
    };
    let mut handler_ref: *mut c_void = null_mut();
    // SAFETY: GetApplicationEventTarget 在主线程有效，InstallEventHandler 仅注册一次全局热键回调。
    unsafe {
        let target = GetApplicationEventTarget();
        if !target.is_null() {
            let _ = InstallEventHandler(
                target,
                Some(carbon_hotkey_callback),
                1,
                &spec,
                null_mut(),
                &mut handler_ref,
            );
        }
    }
}

unsafe extern "C" fn carbon_hotkey_callback(
    _next: EventHandlerCallRef,
    event: EventRef,
    _user_data: *mut c_void,
) -> i32 {
    let mut hk_id = EventHotKeyID {
        signature: 0,
        id: 0,
    };
    // SAFETY: 从 Carbon 事件对象提取 EventHotKeyID。
    let status = unsafe {
        GetEventParameter(
            event,
            EVENT_PARAM_DIRECT_OBJECT,
            TYPE_EVENT_HOTKEY_ID,
            null_mut(),
            std::mem::size_of::<EventHotKeyID>() as u32,
            null_mut(),
            (&mut hk_id as *mut EventHotKeyID).cast::<c_void>(),
        )
    };
    if status != 0 || hk_id.signature != HOTKEY_SIGNATURE {
        return 0;
    }

    if let Some(daemon) = MAC_DAEMON.get() {
        match hk_id.id {
            HOTKEY_ID_LAUNCHER => {
                let frontmost = snapshot_frontmost_macos();
                let _ = daemon.tx.send(PlatformEvent::ToggleLauncher { frontmost });
            }
            HOTKEY_ID_SCREENSHOT => {
                let _ = daemon.tx.send(PlatformEvent::StartScreenshot);
            }
            HOTKEY_ID_CLIPBOARD => {
                let frontmost = snapshot_frontmost_macos();
                let _ = daemon.tx.send(PlatformEvent::ToggleClipboard { frontmost });
            }
            slot_id if slot_id >= 100 => {
                let matched_action = daemon.action_hotkeys.lock().ok().and_then(|map| {
                    map.iter()
                        .find_map(|(id, (s, _))| if *s == slot_id { Some(id.clone()) } else { None })
                });
                if let Some(action_id) = matched_action {
                    let frontmost = snapshot_frontmost_macos();
                    let _ = daemon
                        .tx
                        .send(PlatformEvent::ActionHotkey { action_id, frontmost });
                }
            }
            _ => {}
        }
    }
    0
}

fn register_single_carbon_hotkey(slot_id: u32, spec: &HotkeySpec) -> Result<*mut c_void, String> {
    let (keycode, mods) = hotkey_spec_to_carbon(spec)
        .ok_or_else(|| format!("不支持的 macOS 快捷键按键：{}", spec.display(true)))?;
    let hk_id = EventHotKeyID {
        signature: HOTKEY_SIGNATURE,
        id: slot_id,
    };
    let mut out_ref: *mut c_void = null_mut();
    // SAFETY: RegisterEventHotKey 为无弹窗 Carbon 系统级热键注册。
    let status = unsafe {
        let target = GetApplicationEventTarget();
        if target.is_null() {
            return Err("无法获取 macOS 事件目标".into());
        }
        RegisterEventHotKey(keycode, mods, hk_id, target, 0, &mut out_ref)
    };
    if status == 0 && !out_ref.is_null() {
        Ok(out_ref)
    } else if status == EVENT_HOTKEY_EXISTS_ERR {
        Err(format!("{} 已被系统或其他应用占用", spec.display(true)))
    } else {
        Err(format!(
            "注册 {} 失败 (OSStatus={status})",
            spec.display(true)
        ))
    }
}

fn register_with_fallbacks(
    slot_id: u32,
    primary: Option<&HotkeySpec>,
    fallbacks: &[&HotkeySpec],
    conflict_hint: &str,
) -> (*mut c_void, Option<HotkeySpec>, HotkeyStartupStatus) {
    let Some(pri) = primary else {
        return (
            null_mut(),
            None,
            HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            },
        );
    };

    match register_single_carbon_hotkey(slot_id, pri) {
        Ok(handle) => (
            handle,
            Some(pri.clone()),
            HotkeyStartupStatus {
                active_hotkey: Some(pri.display(true)),
                used_fallback: false,
                conflict_note: None,
            },
        ),
        Err(pri_err) => {
            for fb in fallbacks {
                if *fb == pri {
                    continue;
                }
                if let Ok(fb_handle) = register_single_carbon_hotkey(slot_id, fb) {
                    let fb_disp = fb.display(true);
                    return (
                        fb_handle,
                        Some((*fb).clone()),
                        HotkeyStartupStatus {
                            active_hotkey: Some(fb_disp.clone()),
                            used_fallback: true,
                            conflict_note: Some(format!(
                                "{} 暂不可用（{conflict_hint}），当前已启用备用键 {fb_disp}",
                                pri.display(true)
                            )),
                        },
                    );
                }
            }
            (
                null_mut(),
                None,
                HotkeyStartupStatus {
                    active_hotkey: None,
                    used_fallback: false,
                    conflict_note: Some(pri_err),
                },
            )
        }
    }
}

struct RebindJob {
    slot_id: u32,
    spec: Option<HotkeySpec>,
    reply: mpsc::Sender<HotkeyStartupStatus>,
}

fn is_on_main_thread() -> bool {
    // SAFETY: NSThread.isMainThread 为 Foundation 线程安全只读查询。
    let is_main: Bool = unsafe { msg_send![class!(NSThread), isMainThread] };
    is_main == Bool::YES
}

fn rebind_slot_on_main(slot_id: u32, spec: Option<HotkeySpec>) -> HotkeyStartupStatus {
    if is_on_main_thread() {
        return perform_slot_rebind_on_main(slot_id, spec);
    }
    let (reply_tx, reply_rx) = mpsc::channel();
    let job = Box::new(RebindJob {
        slot_id,
        spec,
        reply: reply_tx,
    });
    // SAFETY: Box::into_raw 在 run_rebind_on_main 中唯一消费并释放。
    unsafe {
        DispatchQueue::main().exec_async_f(Box::into_raw(job).cast::<c_void>(), run_rebind_on_main);
    }
    reply_rx
        .recv_timeout(std::time::Duration::from_millis(400))
        .unwrap_or(HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some("macOS 主线程热键重绑超时".into()),
        })
}

fn perform_slot_rebind_on_main(slot_id: u32, spec: Option<HotkeySpec>) -> HotkeyStartupStatus {
    let Some(daemon) = MAC_DAEMON.get() else {
        return HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some("macOS 守护未初始化".into()),
        };
    };

    let (slot_mutex, item_mutex) = match slot_id {
        HOTKEY_ID_LAUNCHER => (&daemon.launcher_ref, &daemon.menu_item_launcher),
        HOTKEY_ID_SCREENSHOT => (&daemon.screenshot_ref, &daemon.menu_item_screenshot),
        HOTKEY_ID_CLIPBOARD => (&daemon.clipboard_ref, &daemon.menu_item_clipboard),
        _ => {
            return HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: Some("未知热键槽位".into()),
            };
        }
    };

    let prev_ptr = slot_mutex
        .lock()
        .ok()
        .map(|mut g| {
            let old = g.0;
            g.0 = null_mut();
            old
        })
        .unwrap_or(null_mut());

    if !prev_ptr.is_null() {
        // SAFETY: 释放当前已注册的 Carbon EventHotKeyRef。
        unsafe {
            let _ = UnregisterEventHotKey(prev_ptr);
        }
    }

    let (status, active_spec_for_menu) = match &spec {
        None => (
            HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: None,
            },
            None,
        ),
        Some(spec) => match register_single_carbon_hotkey(slot_id, spec) {
            Ok(new_ref) => {
                if let Ok(mut g) = slot_mutex.lock() {
                    g.0 = new_ref;
                }
                (
                    HotkeyStartupStatus {
                        active_hotkey: Some(spec.display(true)),
                        used_fallback: false,
                        conflict_note: None,
                    },
                    Some(spec.clone()),
                )
            }
            Err(err) => (
                HotkeyStartupStatus {
                    active_hotkey: None,
                    used_fallback: false,
                    conflict_note: Some(err),
                },
                None,
            ),
        },
    };

    if let Ok(g) = item_mutex.lock()
        && !g.0.is_null()
    {
        unsafe {
            apply_shortcut_to_menu_item(g.0 as *mut AnyObject, active_spec_for_menu.as_ref());
        }
    }

    status
}

extern "C" fn run_rebind_on_main(ctx: *mut c_void) {
    // SAFETY: ctx 来自 rebind_slot_on_main 的 Box::into_raw。
    let job = unsafe { Box::from_raw(ctx.cast::<RebindJob>()) };
    let status = perform_slot_rebind_on_main(job.slot_id, job.spec);
    let _ = job.reply.send(status);
}

struct ActionRebindJob {
    action_id: String,
    spec: Option<HotkeySpec>,
    reply: mpsc::Sender<HotkeyStartupStatus>,
}

fn perform_action_rebind_on_main(
    action_id: String,
    spec: Option<HotkeySpec>,
) -> HotkeyStartupStatus {
    let Some(daemon) = MAC_DAEMON.get() else {
        return HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some("macOS 守护未初始化".into()),
        };
    };

    let (slot_id, prev_ref) = if let Ok(mut map) = daemon.action_hotkeys.lock() {
        if let Some((slot, ptr)) = map.remove(&action_id) {
            (slot, ptr.0)
        } else {
            let next = daemon
                .next_action_slot
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            (next, null_mut())
        }
    } else {
        return HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some("动态热键表锁失败".into()),
        };
    };

    if !prev_ref.is_null() {
        // SAFETY: 释放当前动作旧 Carbon EventHotKeyRef。
        unsafe {
            let _ = UnregisterEventHotKey(prev_ref);
        }
    }

    match &spec {
        None => HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: None,
        },
        Some(spec) => match register_single_carbon_hotkey(slot_id, spec) {
            Ok(new_ref) => {
                if let Ok(mut map) = daemon.action_hotkeys.lock() {
                    map.insert(action_id, (slot_id, SendPtr(new_ref)));
                }
                HotkeyStartupStatus {
                    active_hotkey: Some(spec.display(true)),
                    used_fallback: false,
                    conflict_note: None,
                }
            }
            Err(err) => {
                if let Ok(mut map) = daemon.action_hotkeys.lock() {
                    map.insert(action_id, (slot_id, SendPtr(null_mut())));
                }
                HotkeyStartupStatus {
                    active_hotkey: None,
                    used_fallback: false,
                    conflict_note: Some(err),
                }
            }
        },
    }
}

extern "C" fn run_action_rebind_on_main(ctx: *mut c_void) {
    // SAFETY: ctx 来自 rebind_action_hotkey 的 Box::into_raw。
    let job = unsafe { Box::from_raw(ctx.cast::<ActionRebindJob>()) };
    let status = perform_action_rebind_on_main(job.action_id, job.spec);
    let _ = job.reply.send(status);
}

fn status_target_class() -> &'static AnyClass {
    static CLASS: OnceLock<&'static AnyClass> = OnceLock::new();
    CLASS.get_or_init(|| {
        let mut decl =
            ClassBuilder::new(c"NookimStatusTarget", class!(NSObject)).expect("NookimStatusTarget");
        unsafe {
            decl.add_method(
                sel!(onMenuAction:),
                on_status_menu_action as extern "C" fn(_, Sel, *mut AnyObject),
            );
        }
        decl.register()
    })
}

extern "C" fn on_status_menu_action(_this: &AnyObject, _sel: Sel, sender: *mut AnyObject) {
    if sender.is_null() {
        return;
    }
    // SAFETY: sender 为触发点击的 NSMenuItem。
    let tag: isize = unsafe { msg_send![sender, tag] };
    let Some(daemon) = MAC_DAEMON.get() else {
        return;
    };
    match tag {
        MENU_TAG_TOGGLE => {
            let frontmost = snapshot_frontmost_macos();
            let _ = daemon.tx.send(PlatformEvent::ToggleLauncher { frontmost });
        }
        MENU_TAG_CLIPBOARD => {
            let frontmost = snapshot_frontmost_macos();
            let _ = daemon.tx.send(PlatformEvent::ToggleClipboard { frontmost });
        }
        MENU_TAG_SCREENSHOT => {
            let _ = daemon.tx.send(PlatformEvent::StartScreenshot);
        }
        MENU_TAG_SETTINGS => {
            let _ = daemon.tx.send(PlatformEvent::OpenSettings);
        }
        MENU_TAG_QUIT => {
            let _ = daemon.tx.send(PlatformEvent::Quit);
        }
        _ => {}
    }
}

extern "C" fn init_status_item_on_main(ctx: *mut c_void) {
    // SAFETY: ctx 来自 start_macos_daemon 的 Box::into_raw。
    let (launcher_spec, clipboard_spec, screenshot_spec) = unsafe {
        *Box::from_raw(ctx.cast::<(Option<HotkeySpec>, Option<HotkeySpec>, Option<HotkeySpec>)>())
    };
    let Some(daemon) = MAC_DAEMON.get() else {
        return;
    };

    unsafe {
        let status_bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
        if status_bar.is_null() {
            return;
        }
        // NSVariableStatusItemLength = -1.0
        let status_item: *mut AnyObject = msg_send![status_bar, statusItemWithLength: -1.0f64];
        if status_item.is_null() {
            return;
        }
        let _: *mut AnyObject = msg_send![status_item, retain];

        let target_cls = status_target_class();
        let target: *mut AnyObject = msg_send![target_cls, new];

        let button: *mut AnyObject = msg_send![status_item, button];
        if !button.is_null() {
            if let Some(icon) = build_tray_template_image(TrayState::Normal) {
                let _: () = msg_send![button, setImage: icon];
            } else {
                let fallback_title = NSString::from_str("桌角");
                let _: () = msg_send![button, setTitle: &*fallback_title];
            }
            let tip_label = launcher_spec
                .as_ref()
                .map(|s| format!("桌角 · Nookim（{}）", s.display(true)))
                .unwrap_or_else(|| "桌角 · Nookim".into());
            let tip = NSString::from_str(&tip_label);
            let _: () = msg_send![button, setToolTip: &*tip];
        }

        let menu: *mut AnyObject = msg_send![class!(NSMenu), alloc];
        let menu_title = NSString::from_str("Nookim");
        let menu: *mut AnyObject = msg_send![menu, initWithTitle: &*menu_title];

        let settings_spec = HotkeySpec::parse("Meta+,");

        let item_launcher = add_menu_item(
            menu,
            target,
            "打开桌角",
            Some("magnifyingglass"),
            launcher_spec.as_ref(),
            MENU_TAG_TOGGLE,
        );
        let item_clipboard = add_menu_item(
            menu,
            target,
            "剪贴板",
            Some("doc.on.clipboard"),
            clipboard_spec.as_ref(),
            MENU_TAG_CLIPBOARD,
        );
        let item_screenshot = add_menu_item(
            menu,
            target,
            "截屏",
            Some("crop"),
            screenshot_spec.as_ref(),
            MENU_TAG_SCREENSHOT,
        );
        add_menu_separator(menu);
        let _ = add_menu_item(
            menu,
            target,
            "设置…",
            Some("gearshape"),
            settings_spec.as_ref(),
            MENU_TAG_SETTINGS,
        );
        let _ = add_menu_item(menu, target, "退出", Some("power"), None, MENU_TAG_QUIT);

        let _: () = msg_send![status_item, setMenu: menu];
        let _: () = msg_send![menu, release];

        if let Ok(mut g) = daemon.status_item.lock() {
            g.0 = status_item.cast::<c_void>();
        }
        if let Ok(mut g) = daemon.menu_target.lock() {
            g.0 = target.cast::<c_void>();
        }
        if let Ok(mut g) = daemon.menu_item_launcher.lock() {
            g.0 = item_launcher.cast::<c_void>();
        }
        if let Ok(mut g) = daemon.menu_item_clipboard.lock() {
            g.0 = item_clipboard.cast::<c_void>();
        }
        if let Ok(mut g) = daemon.menu_item_screenshot.lock() {
            g.0 = item_screenshot.cast::<c_void>();
        }
    }
}

unsafe fn add_menu_item(
    menu: *mut AnyObject,
    target: *mut AnyObject,
    title: &str,
    sf_symbol: Option<&str>,
    shortcut: Option<&HotkeySpec>,
    tag: isize,
) -> *mut AnyObject {
    unsafe {
        let ns_title = NSString::from_str(title);
        let empty_key = NSString::from_str("");
        let item: *mut AnyObject = msg_send![class!(NSMenuItem), alloc];
        let item: *mut AnyObject = msg_send![
            item,
            initWithTitle: &*ns_title,
            action: sel!(onMenuAction:),
            keyEquivalent: &*empty_key
        ];
        if item.is_null() {
            return null_mut();
        }
        let _: () = msg_send![item, setTarget: target];
        let _: () = msg_send![item, setTag: tag];
        apply_shortcut_to_menu_item(item, shortcut);

        if let Some(sym_name) = sf_symbol {
            let ns_sym = NSString::from_str(sym_name);
            let sym_img: *mut AnyObject = msg_send![
                class!(NSImage),
                imageWithSystemSymbolName: &*ns_sym,
                accessibilityDescription: std::ptr::null::<NSString>()
            ];
            if !sym_img.is_null() {
                let _: () = msg_send![sym_img, setTemplate: Bool::YES];
                let _: () = msg_send![item, setImage: sym_img];
            }
        }

        let _: () = msg_send![menu, addItem: item];
        let _: () = msg_send![item, release];
        item
    }
}

unsafe fn apply_shortcut_to_menu_item(item: *mut AnyObject, shortcut: Option<&HotkeySpec>) {
    let (key_eq, mod_mask) = hotkey_spec_to_ns_menu_shortcut(shortcut);
    unsafe {
        let ns_key = NSString::from_str(&key_eq);
        let _: () = msg_send![item, setKeyEquivalent: &*ns_key];
        let _: () = msg_send![item, setKeyEquivalentModifierMask: mod_mask];
    }
}

pub(crate) fn hotkey_spec_to_ns_menu_shortcut(spec: Option<&HotkeySpec>) -> (String, usize) {
    let Some(spec) = spec else {
        return (String::new(), 0);
    };

    let mut mask = 0usize;
    for m in &spec.modifiers {
        match m {
            HotkeyModifier::Meta => mask |= NS_EVENT_MOD_COMMAND,
            HotkeyModifier::Alt => mask |= NS_EVENT_MOD_OPTION,
            HotkeyModifier::Ctrl => mask |= NS_EVENT_MOD_CONTROL,
            HotkeyModifier::Shift => mask |= NS_EVENT_MOD_SHIFT,
        }
    }

    let key_str = match spec.key.as_str() {
        "Space" => " ".to_string(),
        "Enter" => "\r".to_string(),
        "Tab" => "\t".to_string(),
        "Esc" => "\u{001B}".to_string(),
        "Backspace" => "\u{0008}".to_string(),
        "Delete" => "\u{007F}".to_string(),
        "Up" => "\u{F700}".to_string(),
        "Down" => "\u{F701}".to_string(),
        "Left" => "\u{F702}".to_string(),
        "Right" => "\u{F703}".to_string(),
        fkey if fkey.starts_with('F') && fkey.len() >= 2 => {
            if let Ok(n) = fkey[1..].parse::<u32>()
                && (1..=20).contains(&n)
                && let Some(ch) = char::from_u32(0xF704 + (n - 1))
            {
                ch.to_string()
            } else {
                return (String::new(), 0);
            }
        }
        single if single.len() == 1 => single.to_ascii_lowercase(),
        _ => return (String::new(), 0),
    };

    (key_str, mask)
}

unsafe fn add_menu_separator(menu: *mut AnyObject) {
    unsafe {
        let sep: *mut AnyObject = msg_send![class!(NSMenuItem), separatorItem];
        if !sep.is_null() {
            let _: () = msg_send![menu, addItem: sep];
        }
    }
}

extern "C" fn update_tray_on_main(ctx: *mut c_void) {
    // SAFETY: ctx 来自 set_tray_state 的 Box::into_raw。
    let (state, tip) = unsafe { *Box::from_raw(ctx.cast::<(TrayState, String)>()) };
    let Some(daemon) = MAC_DAEMON.get() else {
        return;
    };
    let status_item = daemon
        .status_item
        .lock()
        .ok()
        .map(|g| g.0 as *mut AnyObject)
        .unwrap_or(null_mut());
    if status_item.is_null() {
        return;
    }
    unsafe {
        let button: *mut AnyObject = msg_send![status_item, button];
        if !button.is_null() {
            if let Some(icon) = build_tray_template_image(state) {
                let _: () = msg_send![button, setImage: icon];
            }
            let ns_tip = NSString::from_str(&tip);
            let _: () = msg_send![button, setToolTip: &*ns_tip];
        }
    }
}

extern "C" fn shutdown_on_main(_ctx: *mut c_void) {
    let Some(daemon) = MAC_DAEMON.get() else {
        return;
    };
    for slot in [
        &daemon.launcher_ref,
        &daemon.screenshot_ref,
        &daemon.clipboard_ref,
    ] {
        if let Ok(mut g) = slot.lock()
            && !g.0.is_null()
        {
            unsafe {
                let _ = UnregisterEventHotKey(g.0);
            }
            g.0 = null_mut();
        }
    }
    if let Ok(mut map) = daemon.action_hotkeys.lock() {
        for (_, (_, ptr)) in map.drain() {
            if !ptr.0.is_null() {
                unsafe {
                    let _ = UnregisterEventHotKey(ptr.0);
                }
            }
        }
    }
    if let Ok(mut g) = daemon.status_item.lock()
        && !g.0.is_null()
    {
        unsafe {
            let status_bar: *mut AnyObject = msg_send![class!(NSStatusBar), systemStatusBar];
            if !status_bar.is_null() {
                let _: () = msg_send![status_bar, removeStatusItem: g.0 as *mut AnyObject];
            }
            let _: () = msg_send![g.0 as *mut AnyObject, release];
        }
        g.0 = null_mut();
    }
}

/// 使用 AppKit `NSBezierPath` 矢量抗锯齿绘制与 macOS 顶部状态栏光学比例协调的 `18x18pt`（`@2x = 36x36px`）Template 图标：
/// - `~1.85pt` 圆角笔触 + 充足四周呼吸留白，消除此前 `3px` 直角粗块造成的沉重突兀感；
/// - 完整保留方案 A Seat（左上圆角桌角 + 右下圆润落点）与方案 C 三态止挡语义。
unsafe fn build_tray_template_image(state: TrayState) -> Option<*mut AnyObject> {
    use objc2_foundation::{NSPoint, NSRect};

    const LOGICAL_PT: f64 = 18.0;
    const SCALE: f64 = 2.0;
    const PX: isize = 36;

    unsafe {
        let color_space = NSString::from_str("NSCalibratedRGBColorSpace");
        let rep: *mut AnyObject = msg_send![class!(NSBitmapImageRep), alloc];
        let rep: *mut AnyObject = msg_send![
            rep,
            initWithBitmapDataPlanes: std::ptr::null_mut::<*mut u8>(),
            pixelsWide: PX,
            pixelsHigh: PX,
            bitsPerSample: 8isize,
            samplesPerPixel: 4isize,
            hasAlpha: Bool::YES,
            isPlanar: Bool::NO,
            colorSpaceName: &*color_space,
            bytesPerRow: 0isize,
            bitsPerPixel: 0isize
        ];
        if rep.is_null() {
            return None;
        }
        let rep: *mut AnyObject = msg_send![rep, autorelease];
        // 将画布逻辑尺寸设为 18x18pt，CoreGraphics 自动按 2x Retina 采样绘制 36x36 像素
        let _: () = msg_send![rep, setSize: NSSize::new(LOGICAL_PT, LOGICAL_PT)];

        let ctx: *mut AnyObject =
            msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: rep];
        if ctx.is_null() {
            return None;
        }

        let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
        let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: ctx];
        let _: () = msg_send![ctx, setShouldAntialias: Bool::YES];

        let black: *mut AnyObject = msg_send![class!(NSColor), blackColor];
        let _: () = msg_send![black, setStroke];
        let _: () = msg_send![black, setFill];

        // 1. 左上圆角桌角折线（AppKit 左下原点：从左下 (3.7, 4.0) 向上至圆弧 (6.2, 11.8, R=2.5) 再向右至 (14.0, 14.3)）
        let corner_path: *mut AnyObject = msg_send![class!(NSBezierPath), bezierPath];
        let _: () = msg_send![corner_path, setLineWidth: 1.85f64];
        // NSLineCapStyleRound = 1, NSLineJoinStyleRound = 1
        let _: () = msg_send![corner_path, setLineCapStyle: 1usize];
        let _: () = msg_send![corner_path, setLineJoinStyle: 1usize];
        let _: () = msg_send![corner_path, moveToPoint: NSPoint::new(3.7, 4.0)];
        let _: () = msg_send![corner_path, lineToPoint: NSPoint::new(3.7, 11.8)];
        let _: () = msg_send![
            corner_path,
            appendBezierPathWithArcWithCenter: NSPoint::new(6.2, 11.8),
            radius: 2.5f64,
            startAngle: 180.0f64,
            endAngle: 90.0f64,
            clockwise: Bool::YES
        ];
        let _: () = msg_send![corner_path, lineToPoint: NSPoint::new(14.0, 14.3)];
        let _: () = msg_send![corner_path, stroke];

        // 2. 右下实心圆润落点（中心 (12.6, 5.4)，半径 1.45pt）
        let dot_rect = NSRect::new(NSPoint::new(12.6 - 1.45, 5.4 - 1.45), NSSize::new(2.9, 2.9));
        let dot_path: *mut AnyObject =
            msg_send![class!(NSBezierPath), bezierPathWithOvalInRect: dot_rect];
        let _: () = msg_send![dot_path, fill];

        // 3. 三态内部止挡标记
        match state {
            TrayState::Normal => {}
            TrayState::Paused => {
                let bar: *mut AnyObject = msg_send![class!(NSBezierPath), bezierPath];
                let _: () = msg_send![bar, setLineWidth: 1.55f64];
                let _: () = msg_send![bar, setLineCapStyle: 1usize];
                let _: () = msg_send![bar, moveToPoint: NSPoint::new(7.6, 9.6)];
                let _: () = msg_send![bar, lineToPoint: NSPoint::new(13.0, 9.6)];
                let _: () = msg_send![bar, stroke];
            }
            TrayState::Attention => {
                let diamond: *mut AnyObject = msg_send![class!(NSBezierPath), bezierPath];
                let _: () = msg_send![diamond, moveToPoint: NSPoint::new(9.6, 11.5)];
                let _: () = msg_send![diamond, lineToPoint: NSPoint::new(11.5, 9.6)];
                let _: () = msg_send![diamond, lineToPoint: NSPoint::new(9.6, 7.7)];
                let _: () = msg_send![diamond, lineToPoint: NSPoint::new(7.7, 9.6)];
                let _: () = msg_send![diamond, closePath];
                let _: () = msg_send![diamond, fill];
            }
        }

        let _: () = msg_send![ctx, flushGraphics];
        let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];

        let img: *mut AnyObject = msg_send![class!(NSImage), alloc];
        let img: *mut AnyObject =
            msg_send![img, initWithSize: NSSize::new(LOGICAL_PT, LOGICAL_PT)];
        if img.is_null() {
            return None;
        }
        let _: () = msg_send![img, addRepresentation: rep];
        let _: () = msg_send![img, setTemplate: Bool::YES];
        let _ = SCALE;
        let img: *mut AnyObject = msg_send![img, autorelease];
        Some(img)
    }
}

pub(crate) fn hotkey_spec_to_carbon(spec: &HotkeySpec) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    for m in &spec.modifiers {
        match m {
            HotkeyModifier::Meta => mods |= CARBON_CMD_KEY,
            HotkeyModifier::Alt => mods |= CARBON_OPTION_KEY,
            HotkeyModifier::Ctrl => mods |= CARBON_CONTROL_KEY,
            HotkeyModifier::Shift => mods |= CARBON_SHIFT_KEY,
        }
    }

    let keycode = match spec.key.as_str() {
        "A" => 0x00,
        "S" => 0x01,
        "D" => 0x02,
        "F" => 0x03,
        "H" => 0x04,
        "G" => 0x05,
        "Z" => 0x06,
        "X" => 0x07,
        "C" => 0x08,
        "V" => 0x09,
        "B" => 0x0B,
        "Q" => 0x0C,
        "W" => 0x0D,
        "E" => 0x0E,
        "R" => 0x0F,
        "Y" => 0x10,
        "T" => 0x11,
        "1" => 0x12,
        "2" => 0x13,
        "3" => 0x14,
        "4" => 0x15,
        "6" => 0x16,
        "5" => 0x17,
        "=" => 0x18,
        "9" => 0x19,
        "7" => 0x1A,
        "-" => 0x1B,
        "8" => 0x1C,
        "0" => 0x1D,
        "]" => 0x1E,
        "O" => 0x1F,
        "U" => 0x20,
        "[" => 0x21,
        "I" => 0x22,
        "P" => 0x23,
        "Enter" => 0x24,
        "L" => 0x25,
        "J" => 0x26,
        "'" => 0x27,
        "K" => 0x28,
        ";" => 0x29,
        "\\" => 0x2A,
        "," => 0x2B,
        "/" => 0x2C,
        "N" => 0x2D,
        "M" => 0x2E,
        "." => 0x2F,
        "Tab" => 0x30,
        "Space" => 0x31,
        "`" => 0x32,
        "Backspace" => 0x33,
        "Esc" => 0x35,
        "F17" => 0x40,
        "F18" => 0x4F,
        "F19" => 0x50,
        "F20" => 0x5A,
        "F5" => 0x60,
        "F6" => 0x61,
        "F7" => 0x62,
        "F3" => 0x63,
        "F8" => 0x64,
        "F9" => 0x65,
        "F11" => 0x67,
        "F13" => 0x69,
        "F16" => 0x6A,
        "F14" => 0x6B,
        "F10" => 0x6D,
        "F12" => 0x6F,
        "F15" => 0x71,
        "Delete" => 0x75,
        "F4" => 0x76,
        "F2" => 0x78,
        "F1" => 0x7A,
        "Left" => 0x7B,
        "Right" => 0x7C,
        "Down" => 0x7D,
        "Up" => 0x7E,
        _ => return None,
    };

    // 非功能键必须包含至少 1 个修饰键，防止把普通单字母注册为系统全局热键锁死打字
    let is_function_key = spec.key.starts_with('F')
        && spec.key[1..].chars().all(|c| c.is_ascii_digit())
        && spec.key.len() >= 2;
    if mods == 0 && !is_function_key {
        return None;
    }

    Some((keycode, mods))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn carbon_hotkey_translation_covers_user_chosen_mac_hotkeys() {
        let cmd_space = HotkeySpec::parse("Meta+Space").unwrap();
        assert_eq!(
            hotkey_spec_to_carbon(&cmd_space),
            Some((0x31, CARBON_CMD_KEY))
        );

        let opt_v = HotkeySpec::parse("Alt+V").unwrap();
        assert_eq!(
            hotkey_spec_to_carbon(&opt_v),
            Some((0x09, CARBON_OPTION_KEY))
        );

        let f1 = HotkeySpec::parse("F1").unwrap();
        assert_eq!(hotkey_spec_to_carbon(&f1), Some((0x7A, 0)));

        // 普通单字母无修饰键必须拒绝全局拦截
        let bare_a = HotkeySpec::parse("A").unwrap();
        assert_eq!(hotkey_spec_to_carbon(&bare_a), None);
    }

    #[test]
    fn ns_menu_shortcut_formats_lowercase_letters_space_and_bare_function_keys() {
        let cmd_space = HotkeySpec::parse("Meta+Space").unwrap();
        assert_eq!(
            hotkey_spec_to_ns_menu_shortcut(Some(&cmd_space)),
            (" ".into(), NS_EVENT_MOD_COMMAND)
        );

        // 单字母必须转小写且不误带 Shift 掩码，防止 ⌥V 被 AppKit 渲染成 ⇧⌥V
        let opt_v = HotkeySpec::parse("Alt+V").unwrap();
        assert_eq!(
            hotkey_spec_to_ns_menu_shortcut(Some(&opt_v)),
            ("v".into(), NS_EVENT_MOD_OPTION)
        );

        // F1 无修饰键时掩码必须为 0，防止 NSMenuItem 默认附加 ⌘ 变成 ⌘F1
        let f1 = HotkeySpec::parse("F1").unwrap();
        assert_eq!(
            hotkey_spec_to_ns_menu_shortcut(Some(&f1)),
            ("\u{F704}".into(), 0)
        );

        let cmd_comma = HotkeySpec::parse("Meta+,").unwrap();
        assert_eq!(
            hotkey_spec_to_ns_menu_shortcut(Some(&cmd_comma)),
            (",".into(), NS_EVENT_MOD_COMMAND)
        );
    }
}
