use std::cell::RefCell;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use nookim_sdk::{HotkeyModifier, HotkeySpec, TrayState};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPV5HEADER, CreateBitmap, CreateDIBSection, DIB_RGB_COLORS, DeleteObject, GetDC,
    ReleaseDC,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, RegisterHotKey, UnregisterHotKey,
    VK_BACK, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F1, VK_LEFT, VK_OEM_COMMA, VK_OEM_PERIOD,
    VK_RETURN, VK_RIGHT, VK_SPACE, VK_TAB, VK_UP,
};
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, HICON,
    ICONINFO, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TrackPopupMenu,
    TranslateMessage, WM_APP, WM_DESTROY, WM_HOTKEY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
};

use crate::windows::{snapshot_frontmost_win32, to_wide};
use crate::{HotkeyStartupStatus, PlatformEvent};

pub const DAEMON_WINDOW_CLASS: &str = "NookimPlatformDaemonMessageWindow";
pub const WM_NOOKIM_TRAY: u32 = WM_APP + 10;
pub const WM_NOOKIM_WAKE: u32 = WM_APP + 11;
pub const WM_NOOKIM_UPDATE_TRAY: u32 = WM_APP + 12;
pub const WM_NOOKIM_SHUTDOWN: u32 = WM_APP + 13;
pub const WM_NOOKIM_REBIND_HOTKEY: u32 = WM_APP + 14;
pub const WM_NOOKIM_REBIND_SCREENSHOT_HOTKEY: u32 = WM_APP + 15;

const HOTKEY_ID_LAUNCHER: i32 = 1;
const HOTKEY_ID_SCREENSHOT: i32 = 2;
const TRAY_UID: u32 = 0x4E4B_0001;

const MENU_ID_TOGGLE: u32 = 1001;
const MENU_ID_SCREENSHOT: u32 = 1006;
const MENU_ID_THEME: u32 = 1002;
const MENU_ID_SETTINGS: u32 = 1003;
const MENU_ID_KEYMAP_PAUSE: u32 = 1004;
const MENU_ID_KEYMAP_STOP: u32 = 1005;
const MENU_ID_QUIT: u32 = 1009;

type RebindRequest = (Option<HotkeySpec>, mpsc::Sender<HotkeyStartupStatus>);

struct DaemonThreadState {
    tx: mpsc::Sender<PlatformEvent>,
    tray_state: TrayState,
    tooltip: String,
    hotkey_label: String,
    screenshot_hotkey_label: String,
    icon_normal: HICON,
    icon_paused: HICON,
    icon_attention: HICON,
    shared_tray_update: Arc<Mutex<(TrayState, String)>>,
    shared_rebind_req: Arc<Mutex<Option<RebindRequest>>>,
    shared_screenshot_rebind_req: Arc<Mutex<Option<RebindRequest>>>,
}

thread_local! {
    static DAEMON_STATE: RefCell<Option<DaemonThreadState>> = const { RefCell::new(None) };
}

#[derive(Clone)]
pub struct WindowsDaemonController {
    hwnd_raw: Arc<Mutex<Option<isize>>>,
    shared_tray_update: Arc<Mutex<(TrayState, String)>>,
    shared_rebind_req: Arc<Mutex<Option<RebindRequest>>>,
    shared_screenshot_rebind_req: Arc<Mutex<Option<RebindRequest>>>,
}

impl WindowsDaemonController {
    pub fn rebind_launcher_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        let (reply_tx, reply_rx) = mpsc::channel();
        if let Ok(mut guard) = self.shared_rebind_req.lock() {
            *guard = Some((spec.cloned(), reply_tx));
        }
        if let Ok(hwnd_guard) = self.hwnd_raw.lock()
            && let Some(raw) = *hwnd_guard
        {
            unsafe {
                PostMessageW(raw as HWND, WM_NOOKIM_REBIND_HOTKEY, 0, 0);
            }
        }
        reply_rx
            .recv_timeout(std::time::Duration::from_millis(800))
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: Some("热键重绑超时".into()),
            })
    }

    pub fn rebind_screenshot_hotkey(&self, spec: Option<&HotkeySpec>) -> HotkeyStartupStatus {
        let (reply_tx, reply_rx) = mpsc::channel();
        if let Ok(mut guard) = self.shared_screenshot_rebind_req.lock() {
            *guard = Some((spec.cloned(), reply_tx));
        }
        if let Ok(hwnd_guard) = self.hwnd_raw.lock()
            && let Some(raw) = *hwnd_guard
        {
            unsafe {
                PostMessageW(raw as HWND, WM_NOOKIM_REBIND_SCREENSHOT_HOTKEY, 0, 0);
            }
        }
        reply_rx
            .recv_timeout(std::time::Duration::from_millis(800))
            .unwrap_or(HotkeyStartupStatus {
                active_hotkey: None,
                used_fallback: false,
                conflict_note: Some("截屏热键重绑超时".into()),
            })
    }

    pub fn set_tray_state(&self, state: TrayState, tooltip: &str) {
        if let Ok(mut guard) = self.shared_tray_update.lock() {
            *guard = (state, tooltip.to_string());
        }
        if let Ok(hwnd_guard) = self.hwnd_raw.lock()
            && let Some(raw) = *hwnd_guard
        {
            unsafe {
                PostMessageW(raw as HWND, WM_NOOKIM_UPDATE_TRAY, 0, 0);
            }
        }
    }

    pub fn shutdown(&self) {
        if let Ok(hwnd_guard) = self.hwnd_raw.lock()
            && let Some(raw) = *hwnd_guard
        {
            unsafe {
                PostMessageW(raw as HWND, WM_NOOKIM_SHUTDOWN, 0, 0);
            }
        }
    }
}

pub fn start_windows_daemon(
    primary_hotkey: Option<&HotkeySpec>,
    fallback_hotkey: Option<&HotkeySpec>,
    screenshot_hotkey: Option<&HotkeySpec>,
) -> (
    mpsc::Receiver<PlatformEvent>,
    HotkeyStartupStatus,
    HotkeyStartupStatus,
    WindowsDaemonController,
) {
    let (event_tx, event_rx) = mpsc::channel();
    let (ready_tx, ready_rx) =
        mpsc::channel::<(Option<isize>, HotkeyStartupStatus, HotkeyStartupStatus)>();

    let primary = primary_hotkey.cloned();
    let fallback = fallback_hotkey.cloned();
    let screenshot_hk = screenshot_hotkey.cloned();
    let hwnd_raw = Arc::new(Mutex::new(None));
    let shared_tray_update = Arc::new(Mutex::new((TrayState::Normal, "桌角 · Nookim".to_string())));
    let shared_rebind_req: Arc<Mutex<Option<RebindRequest>>> = Arc::new(Mutex::new(None));
    let shared_screenshot_rebind_req: Arc<Mutex<Option<RebindRequest>>> =
        Arc::new(Mutex::new(None));

    let hwnd_slot = hwnd_raw.clone();
    let tray_update_slot = shared_tray_update.clone();
    let rebind_req_slot = shared_rebind_req.clone();
    let screenshot_rebind_slot = shared_screenshot_rebind_req.clone();

    thread::Builder::new()
        .name("nookim-win-daemon".into())
        .spawn(move || unsafe {
            let hinstance = GetModuleHandleW(null());
            let class_w = to_wide(DAEMON_WINDOW_CLASS);
            let wc = WNDCLASSW {
                style: 0,
                lpfnWndProc: Some(daemon_wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: class_w.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_w.as_ptr(),
                class_w.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                null_mut(),
                null_mut(),
                hinstance,
                null(),
            );

            if hwnd.is_null() {
                let _ = ready_tx.send((
                    None,
                    HotkeyStartupStatus {
                        active_hotkey: None,
                        used_fallback: false,
                        conflict_note: Some("Windows 消息窗口创建失败".into()),
                    },
                    HotkeyStartupStatus {
                        active_hotkey: None,
                        used_fallback: false,
                        conflict_note: None,
                    },
                ));
                return;
            }

            if let Ok(mut guard) = hwnd_slot.lock() {
                *guard = Some(hwnd as isize);
            }

            // 尝试注册主全局热键；若被 Flow Launcher 等外部软件占用，优雅降级到本机备用热键
            let status = register_launcher_hotkey_with_fallback(
                hwnd,
                primary.as_ref(),
                fallback.as_ref(),
            );
            // 尝试注册截屏热键（默认 F1；若被 Snipaste 占用则优雅退回 Ctrl+Shift+A，绝不冲突报错）
            let screenshot_fallback = HotkeySpec::parse("Ctrl+Shift+A");
            let screenshot_status = register_hotkey_slot_with_fallback(
                hwnd,
                HOTKEY_ID_SCREENSHOT,
                screenshot_hk.as_ref(),
                screenshot_fallback.as_ref(),
            );

            let initial_tray_state = if status.conflict_note.is_some() {
                TrayState::Attention
            } else {
                TrayState::Normal
            };
            let hotkey_label = status
                .active_hotkey
                .clone()
                .unwrap_or_else(|| "未绑定".into());
            let screenshot_hotkey_label = screenshot_status
                .active_hotkey
                .clone()
                .unwrap_or_else(|| "未绑定".into());
            let initial_tooltip = match &status.conflict_note {
                Some(note) => format!("桌角 · Nookim（{note}）"),
                None => format!("桌角 · Nookim（{hotkey_label}）"),
            };

            let icon_normal = build_register_tray_icon(TrayState::Normal);
            let icon_paused = build_register_tray_icon(TrayState::Paused);
            let icon_attention = build_register_tray_icon(TrayState::Attention);

            let init_icon = match initial_tray_state {
                TrayState::Normal => icon_normal,
                TrayState::Paused => icon_paused,
                TrayState::Attention => icon_attention,
            };
            add_tray_icon(hwnd, init_icon, &initial_tooltip);

            DAEMON_STATE.with(|cell| {
                *cell.borrow_mut() = Some(DaemonThreadState {
                    tx: event_tx,
                    tray_state: initial_tray_state,
                    tooltip: initial_tooltip,
                    hotkey_label,
                    screenshot_hotkey_label,
                    icon_normal,
                    icon_paused,
                    icon_attention,
                    shared_tray_update: tray_update_slot,
                    shared_rebind_req: rebind_req_slot,
                    shared_screenshot_rebind_req: screenshot_rebind_slot,
                });
            });

            let _ = ready_tx.send((Some(hwnd as isize), status, screenshot_status));

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            UnregisterHotKey(hwnd, HOTKEY_ID_LAUNCHER);
            UnregisterHotKey(hwnd, HOTKEY_ID_SCREENSHOT);
            remove_tray_icon(hwnd);

            DAEMON_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().take() {
                    if !st.icon_normal.is_null() {
                        DestroyIcon(st.icon_normal);
                    }
                    if !st.icon_paused.is_null() {
                        DestroyIcon(st.icon_paused);
                    }
                    if !st.icon_attention.is_null() {
                        DestroyIcon(st.icon_attention);
                    }
                }
            });
        })
        .expect("failed to spawn Windows daemon thread");

    let (_, hotkey_status, screenshot_hotkey_status) = ready_rx.recv().unwrap_or((
        None,
        HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some("后台守护初始化超时".into()),
        },
        HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: None,
        },
    ));

    (
        event_rx,
        hotkey_status,
        screenshot_hotkey_status,
        WindowsDaemonController {
            hwnd_raw,
            shared_tray_update,
            shared_rebind_req,
            shared_screenshot_rebind_req,
        },
    )
}

unsafe fn register_launcher_hotkey_with_fallback(
    hwnd: HWND,
    primary: Option<&HotkeySpec>,
    fallback: Option<&HotkeySpec>,
) -> HotkeyStartupStatus {
    unsafe { register_hotkey_slot_with_fallback(hwnd, HOTKEY_ID_LAUNCHER, primary, fallback) }
}

unsafe fn register_hotkey_slot_with_fallback(
    hwnd: HWND,
    slot_id: i32,
    primary: Option<&HotkeySpec>,
    fallback: Option<&HotkeySpec>,
) -> HotkeyStartupStatus {
    if let Some(spec) = primary {
        if let Some((mods, vk)) = hotkey_to_win32(spec)
            && unsafe { RegisterHotKey(hwnd, slot_id, mods | MOD_NOREPEAT, vk) } != 0
        {
            return HotkeyStartupStatus {
                active_hotkey: Some(spec.display(false)),
                used_fallback: false,
                conflict_note: None,
            };
        }
        let primary_label = spec.display(false);
        if let Some(fb) = fallback
            && let Some((mods, vk)) = hotkey_to_win32(fb)
            && unsafe { RegisterHotKey(hwnd, slot_id, mods | MOD_NOREPEAT, vk) } != 0
        {
            let fb_label = fb.display(false);
            return HotkeyStartupStatus {
                active_hotkey: Some(fb_label.clone()),
                used_fallback: true,
                conflict_note: Some(format!("{primary_label} 已被占用，已启用备用 {fb_label}")),
            };
        }

        return HotkeyStartupStatus {
            active_hotkey: None,
            used_fallback: false,
            conflict_note: Some(format!("{primary_label} 已被其他软件占用，可通过托盘触发")),
        };
    }

    HotkeyStartupStatus {
        active_hotkey: None,
        used_fallback: false,
        conflict_note: None,
    }
}

fn hotkey_to_win32(spec: &HotkeySpec) -> Option<(u32, u32)> {
    let mut mods = 0u32;
    for m in &spec.modifiers {
        match m {
            HotkeyModifier::Ctrl => mods |= MOD_CONTROL,
            HotkeyModifier::Alt => mods |= MOD_ALT,
            HotkeyModifier::Shift => mods |= MOD_SHIFT,
            HotkeyModifier::Meta => mods |= MOD_WIN,
        }
    }
    let vk: u32 = match spec.key.as_str() {
        "Space" => VK_SPACE as u32,
        "Tab" => VK_TAB as u32,
        "Enter" => VK_RETURN as u32,
        "Esc" => VK_ESCAPE as u32,
        "Backspace" => VK_BACK as u32,
        "Delete" => VK_DELETE as u32,
        "Up" => VK_UP as u32,
        "Down" => VK_DOWN as u32,
        "Left" => VK_LEFT as u32,
        "Right" => VK_RIGHT as u32,
        "," => VK_OEM_COMMA as u32,
        "." => VK_OEM_PERIOD as u32,
        k if k.len() == 1 => {
            let b = k.as_bytes()[0].to_ascii_uppercase();
            if b.is_ascii_alphanumeric() {
                b as u32
            } else {
                return None;
            }
        }
        k if k.starts_with('F') => {
            let n: u32 = k[1..].parse().ok()?;
            if (1..=12).contains(&n) {
                (VK_F1 as u32) + (n - 1)
            } else {
                return None;
            }
        }
        _ => return None,
    };
    Some((mods, vk))
}

unsafe extern "system" fn daemon_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            if wparam as i32 == HOTKEY_ID_LAUNCHER {
                let frontmost = snapshot_frontmost_win32();
                DAEMON_STATE.with(|cell| {
                    if let Some(st) = cell.borrow().as_ref() {
                        let _ = st.tx.send(PlatformEvent::ToggleLauncher { frontmost });
                    }
                });
            } else if wparam as i32 == HOTKEY_ID_SCREENSHOT {
                DAEMON_STATE.with(|cell| {
                    if let Some(st) = cell.borrow().as_ref() {
                        let _ = st.tx.send(PlatformEvent::StartScreenshot);
                    }
                });
            }
            0
        }
        WM_NOOKIM_WAKE => {
            let frontmost = snapshot_frontmost_win32();
            DAEMON_STATE.with(|cell| {
                if let Some(st) = cell.borrow().as_ref() {
                    let _ = st.tx.send(PlatformEvent::ToggleLauncher { frontmost });
                }
            });
            0
        }
        WM_NOOKIM_TRAY => {
            let event = (lparam as u32) & 0xFFFF;
            if event == WM_LBUTTONUP {
                let frontmost = snapshot_frontmost_win32();
                DAEMON_STATE.with(|cell| {
                    if let Some(st) = cell.borrow().as_ref() {
                        let _ = st.tx.send(PlatformEvent::ToggleLauncher { frontmost });
                    }
                });
            } else if event == WM_RBUTTONUP {
                unsafe {
                    show_tray_context_menu(hwnd);
                }
            }
            0
        }
        WM_NOOKIM_UPDATE_TRAY => {
            DAEMON_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    if let Ok(guard) = st.shared_tray_update.lock() {
                        st.tray_state = guard.0;
                        st.tooltip = guard.1.clone();
                    }
                    let icon = match st.tray_state {
                        TrayState::Normal => st.icon_normal,
                        TrayState::Paused => st.icon_paused,
                        TrayState::Attention => st.icon_attention,
                    };
                    unsafe {
                        modify_tray_icon(hwnd, icon, &st.tooltip);
                    }
                }
            });
            0
        }
        WM_NOOKIM_REBIND_HOTKEY => {
            DAEMON_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let req = st.shared_rebind_req.lock().ok().and_then(|mut g| g.take());
                    if let Some((new_spec, reply_tx)) = req {
                        unsafe {
                            UnregisterHotKey(hwnd, HOTKEY_ID_LAUNCHER);
                        }
                        let status = if let Some(spec) = new_spec.as_ref() {
                            if let Some((mods, vk)) = hotkey_to_win32(spec)
                                && unsafe {
                                    RegisterHotKey(hwnd, HOTKEY_ID_LAUNCHER, mods | MOD_NOREPEAT, vk)
                                } != 0
                            {
                                HotkeyStartupStatus {
                                    active_hotkey: Some(spec.display(false)),
                                    used_fallback: false,
                                    conflict_note: None,
                                }
                            } else {
                                let label = spec.display(false);
                                HotkeyStartupStatus {
                                    active_hotkey: None,
                                    used_fallback: false,
                                    conflict_note: Some(format!("{label} 已被其他软件占用")),
                                }
                            }
                        } else {
                            HotkeyStartupStatus {
                                active_hotkey: None,
                                used_fallback: false,
                                conflict_note: None,
                            }
                        };

                        st.hotkey_label = status
                            .active_hotkey
                            .clone()
                            .unwrap_or_else(|| "未绑定".into());
                        st.tray_state = if status.conflict_note.is_some() {
                            TrayState::Attention
                        } else {
                            TrayState::Normal
                        };
                        st.tooltip = match &status.conflict_note {
                            Some(note) => format!("桌角 · Nookim（{note}）"),
                            None => format!("桌角 · Nookim（{}）", st.hotkey_label),
                        };
                        let icon = match st.tray_state {
                            TrayState::Normal => st.icon_normal,
                            TrayState::Paused => st.icon_paused,
                            TrayState::Attention => st.icon_attention,
                        };
                        unsafe {
                            modify_tray_icon(hwnd, icon, &st.tooltip);
                        }
                        let _ = reply_tx.send(status);
                    }
                }
            });
            0
        }
        WM_NOOKIM_REBIND_SCREENSHOT_HOTKEY => {
            DAEMON_STATE.with(|cell| {
                if let Some(st) = cell.borrow_mut().as_mut() {
                    let req = st
                        .shared_screenshot_rebind_req
                        .lock()
                        .ok()
                        .and_then(|mut g| g.take());
                    if let Some((new_spec, reply_tx)) = req {
                        unsafe {
                            UnregisterHotKey(hwnd, HOTKEY_ID_SCREENSHOT);
                        }
                        let status = if let Some(spec) = new_spec.as_ref() {
                            if let Some((mods, vk)) = hotkey_to_win32(spec)
                                && unsafe {
                                    RegisterHotKey(
                                        hwnd,
                                        HOTKEY_ID_SCREENSHOT,
                                        mods | MOD_NOREPEAT,
                                        vk,
                                    )
                                } != 0
                            {
                                HotkeyStartupStatus {
                                    active_hotkey: Some(spec.display(false)),
                                    used_fallback: false,
                                    conflict_note: None,
                                }
                            } else {
                                let label = spec.display(false);
                                HotkeyStartupStatus {
                                    active_hotkey: None,
                                    used_fallback: false,
                                    conflict_note: Some(format!("{label} 已被其他软件占用")),
                                }
                            }
                        } else {
                            HotkeyStartupStatus {
                                active_hotkey: None,
                                used_fallback: false,
                                conflict_note: None,
                            }
                        };
                        st.screenshot_hotkey_label = status
                            .active_hotkey
                            .clone()
                            .unwrap_or_else(|| "未绑定".into());
                        let _ = reply_tx.send(status);
                    }
                }
            });
            0
        }
        WM_NOOKIM_SHUTDOWN => {
            unsafe {
                DestroyWindow(hwnd);
            }
            0
        }
        WM_DESTROY => {
            unsafe {
                PostQuitMessage(0);
            }
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn show_tray_context_menu(hwnd: HWND) {
    let (hotkey_label, screenshot_hotkey_label) = DAEMON_STATE.with(|cell| {
        cell.borrow()
            .as_ref()
            .map(|s| (s.hotkey_label.clone(), s.screenshot_hotkey_label.clone()))
            .unwrap_or_else(|| ("Alt+Space".into(), "F1".into()))
    });

    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        let toggle_label = to_wide(&format!("显示 / 隐藏桌角\t{hotkey_label}"));
        let screenshot_label = to_wide(&format!("框选截屏\t{screenshot_hotkey_label}"));
        let theme_label = to_wide("切换主题（烟熏钛灰 / 阳极亮银）");
        let km_pause_label = to_wide("暂停 / 恢复 Mac 键位");
        let km_stop_label = to_wide("紧急停止 Mac 键位\tLCtrl+Space+Esc");
        let settings_label = to_wide("设置中心\tCtrl+,");
        let quit_label = to_wide("退出桌角");

        AppendMenuW(menu, MF_STRING, MENU_ID_TOGGLE as usize, toggle_label.as_ptr());
        AppendMenuW(
            menu,
            MF_STRING,
            MENU_ID_SCREENSHOT as usize,
            screenshot_label.as_ptr(),
        );
        AppendMenuW(menu, MF_STRING, MENU_ID_THEME as usize, theme_label.as_ptr());
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING,
            MENU_ID_KEYMAP_PAUSE as usize,
            km_pause_label.as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            MENU_ID_KEYMAP_STOP as usize,
            km_stop_label.as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING,
            MENU_ID_SETTINGS as usize,
            settings_label.as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(menu, MF_STRING, MENU_ID_QUIT as usize, quit_label.as_ptr());

        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        SetForegroundWindow(hwnd);

        let cmd = TrackPopupMenu(
            menu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
            pt.x,
            pt.y,
            0,
            hwnd,
            null(),
        ) as u32;
        DestroyMenu(menu);

        if cmd == 0 {
            return;
        }
        let frontmost = snapshot_frontmost_win32();
        DAEMON_STATE.with(|cell| {
            if let Some(st) = cell.borrow().as_ref() {
                match cmd {
                    MENU_ID_TOGGLE => {
                        let _ = st.tx.send(PlatformEvent::ToggleLauncher { frontmost });
                    }
                    MENU_ID_SCREENSHOT => {
                        let _ = st.tx.send(PlatformEvent::StartScreenshot);
                    }
                    MENU_ID_THEME => {
                        let _ = st.tx.send(PlatformEvent::ToggleTheme);
                    }
                    MENU_ID_SETTINGS => {
                        let _ = st.tx.send(PlatformEvent::OpenSettings);
                    }
                    MENU_ID_KEYMAP_PAUSE => {
                        let _ = st.tx.send(PlatformEvent::ToggleKeymapPause);
                    }
                    MENU_ID_KEYMAP_STOP => {
                        let _ = st.tx.send(PlatformEvent::EmergencyStopKeymap);
                    }
                    MENU_ID_QUIT => {
                        let _ = st.tx.send(PlatformEvent::Quit);
                    }
                    _ => {}
                }
            }
        });
    }
}

unsafe fn make_nid(hwnd: HWND, icon: HICON, tooltip: &str) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_NOOKIM_TRAY;
    nid.hIcon = icon;

    let wide = to_wide(tooltip);
    let max_len = nid.szTip.len().saturating_sub(1);
    for (dst, &src) in nid.szTip.iter_mut().take(max_len).zip(wide.iter()) {
        *dst = src;
        if src == 0 {
            break;
        }
    }
    nid
}

unsafe fn add_tray_icon(hwnd: HWND, icon: HICON, tooltip: &str) {
    let nid = unsafe { make_nid(hwnd, icon, tooltip) };
    unsafe {
        Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

unsafe fn modify_tray_icon(hwnd: HWND, icon: HICON, tooltip: &str) {
    let nid = unsafe { make_nid(hwnd, icon, tooltip) };
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe fn remove_tray_icon(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_UID;
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &nid);
    }
}

/// 像素级光栅化品牌规范「方案 C · 定位止挡 (Register)」32×32 ARGB 托盘图标：
/// - Normal:    完整 3px 实心 L 型角标 + 右下角 r=2 实体圆点（viewBox 16×16 2x 锐利缩放）
/// - Paused:    追加水平止挡横杠 `M7 7H14V9H7Z`
/// - Attention: 追加中心 4×4 菱形定位标 `M9 6L11 8L9 10L7 8Z`
unsafe fn build_register_tray_icon(state: TrayState) -> HICON {
    const SIZE: i32 = 32;
    let mut header: BITMAPV5HEADER = unsafe { std::mem::zeroed() };
    header.bV5Size = std::mem::size_of::<BITMAPV5HEADER>() as u32;
    header.bV5Width = SIZE;
    header.bV5Height = -SIZE; // top-down DIB
    header.bV5Planes = 1;
    header.bV5BitCount = 32;
    header.bV5Compression = BI_RGB;

    let mut bits_ptr: *mut core::ffi::c_void = null_mut();
    unsafe {
        let hdc = GetDC(null_mut());
        let color_bmp = CreateDIBSection(
            hdc,
            (&header as *const BITMAPV5HEADER).cast(),
            DIB_RGB_COLORS,
            &mut bits_ptr,
            null_mut(),
            0,
        );
        ReleaseDC(null_mut(), hdc);
        if color_bmp.is_null() || bits_ptr.is_null() {
            return null_mut();
        }

        let pixels = std::slice::from_raw_parts_mut(bits_ptr.cast::<u8>(), (SIZE * SIZE * 4) as usize);

        // 阳极亮银纯单色（适配深色 Windows 11 任务栏，符合品牌规范）
        let (r, g, b): (u8, u8, u8) = (0xE8, 0xEE, 0xF5);
        for py in 0..SIZE {
            for px in 0..SIZE {
                // 将 32×32 像素中心映射到 16×16 设计坐标网格
                let x = (px as f32 + 0.5) * 0.5;
                let y = (py as f32 + 0.5) * 0.5;

                let mut inside = false;

                // 1) 实心 L 型桌角折线：M5 2H14V5H6Q5 5 5 6V14H2V5Q2 2 5 2Z
                let in_outer_l =
                    ((2.0..=14.0).contains(&x) && (2.0..=5.0).contains(&y))
                        || ((2.0..=5.0).contains(&x) && (2.0..=14.0).contains(&y));
                if in_outer_l {
                    // 外左上角圆弧 r=3，圆心 (5, 5)
                    let cut_outer_corner = x < 5.0
                        && y < 5.0
                        && ((5.0 - x).powi(2) + (5.0 - y).powi(2)) > 9.0;
                    if !cut_outer_corner {
                        inside = true;
                    }
                }
                // 内角小圆角平滑补偿 (5..6, 5..6)
                if (5.0..=6.0).contains(&x)
                    && (5.0..=6.0).contains(&y)
                    && ((x - 6.0).powi(2) + (y - 6.0).powi(2)) >= 1.0
                {
                    inside = true;
                }

                // 2) 右下角恒定实体圆点：(12, 12), r=2
                if (x - 12.0).powi(2) + (y - 12.0).powi(2) <= 4.0 {
                    inside = true;
                }

                // 3) 方案 C · 定位止挡状态元素
                match state {
                    TrayState::Normal => {}
                    TrayState::Paused => {
                        // 水平止挡横杠：M7 7H14V9H7Z
                        if (7.0..=14.0).contains(&x) && (7.0..=9.0).contains(&y) {
                            inside = true;
                        }
                    }
                    TrayState::Attention => {
                        // 4×4 实心菱形：中心 (9, 8)，曼哈顿半径 2
                        if (x - 9.0).abs() + (y - 8.0).abs() <= 2.0 {
                            inside = true;
                        }
                    }
                }

                let idx = ((py * SIZE + px) * 4) as usize;
                if inside {
                    pixels[idx] = b;
                    pixels[idx + 1] = g;
                    pixels[idx + 2] = r;
                    pixels[idx + 3] = 0xFF;
                } else {
                    pixels[idx] = 0;
                    pixels[idx + 1] = 0;
                    pixels[idx + 2] = 0;
                    pixels[idx + 3] = 0;
                }
            }
        }

        let mask_bmp = CreateBitmap(SIZE, SIZE, 1, 1, null());
        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let hicon = CreateIconIndirect(&info);
        DeleteObject(color_bmp);
        if !mask_bmp.is_null() {
            DeleteObject(mask_bmp);
        }
        hicon
    }
}
