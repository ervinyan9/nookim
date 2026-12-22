use std::cell::RefCell;
use std::io::{self, BufRead, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use nookim_sdk::TargetPrivilege;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, GetCurrentThreadId, HIGH_PRIORITY_CLASS, SetPriorityClass,
    SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
};
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP,
    MAPVK_VK_TO_VSC, MapVirtualKeyW, SendInput,
};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RID_INPUT, RIDEV_INPUTSINK, RIM_TYPEKEYBOARD, RegisterRawInputDevices,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    EVENT_SYSTEM_FOREGROUND, EnumChildWindows, GetClassNameW, GetMessageW,
    GetWindowThreadProcessId, HHOOK, HWND_MESSAGE, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    PostQuitMessage, PostThreadMessageW, RegisterClassW, SetWindowsHookExW, TranslateMessage,
    UnhookWindowsHookEx, WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
    WM_INPUT, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WNDCLASSW,
};

use crate::NOOKIM_INJECT_EXTRA_INFO;
use crate::keymap_engine::{
    KeyDecision, MacKeymapEngine, SynthKeyEvent, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
};
use crate::windows::{
    inspect_pid_win32, snapshot_frontmost_win32, snapshot_window_by_hwnd_win32, to_wide,
};

const RAW_INPUT_WINDOW_CLASS: &str = "NookimKeymapRawInputWindow";
const WM_WORKER_FLUSH: u32 = WM_APP + 101;
const WM_WORKER_EXIT: u32 = WM_APP + 102;
const WM_WORKER_REINSTALL_HOOK: u32 = WM_APP + 103;
const HOOK_WATCHDOG_THRESHOLD_MS: i32 = 2000;

/// 供 `WH_KEYBOARD_LL` 回调在 1ns 内读取的原子总开关（零锁、零 I/O）。
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(true);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static EMERGENCY_TRIGGERED: AtomicBool = AtomicBool::new(false);
static WATCHDOG_ENABLED: AtomicBool = AtomicBool::new(false);
static LAST_HOOK_TICK: AtomicU32 = AtomicU32::new(0);
static LAST_RAW_KEY_TICK: AtomicU32 = AtomicU32::new(0);
static SEND_INPUT_DROP_COUNT: AtomicU32 = AtomicU32::new(0);
static GUARD_CTX: OnceLock<Arc<GuardContext>> = OnceLock::new();

struct GuardContext {
    user_paused: AtomicBool,
    excluded_apps: Mutex<Vec<String>>,
    last_status: Mutex<String>,
}

thread_local! {
    static ENGINE: RefCell<MacKeymapEngine> = RefCell::new(MacKeymapEngine::new());
}

/// 独立子进程入口（`nookim-app --worker keymap`）：
/// - 严格以普通用户权限运行（asInvoker），绝不进入 GPUI 主进程；
/// - 崩溃或异常退出前优先释放全部合成修饰键，防止卡键；
/// - 独立物理急停组合键 `LCtrl+Space+Esc` 直接脱钩退出。
pub fn run_windows_keymap_worker(initial_excluded: Vec<String>) {
    // 崩溃兜底：任何 panic 均优先释放全部合成修饰键
    std::panic::set_hook(Box::new(|_| {
        send_emergency_modifier_release();
    }));

    let normalized_excluded: Vec<String> = initial_excluded
        .into_iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let guard_ctx = GUARD_CTX
        .get_or_init(|| {
            Arc::new(GuardContext {
                user_paused: AtomicBool::new(false),
                excluded_apps: Mutex::new(Vec::new()),
                last_status: Mutex::new(String::new()),
            })
        })
        .clone();
    guard_ctx.user_paused.store(false, Ordering::SeqCst);
    if let Ok(mut ex) = guard_ctx.excluded_apps.lock() {
        *ex = normalized_excluded;
    }
    if let Ok(mut last) = guard_ctx.last_status.lock() {
        last.clear();
    }
    let stop_flag = Arc::new(AtomicBool::new(false));

    unsafe {
        let _ = SetPriorityClass(GetCurrentProcess(), HIGH_PRIORITY_CLASS);
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }

    let hook_tid = unsafe { GetCurrentThreadId() };
    HOOK_THREAD_ID.store(hook_tid, Ordering::SeqCst);
    HOOK_ACTIVE.store(true, Ordering::SeqCst);
    EMERGENCY_TRIGGERED.store(false, Ordering::SeqCst);
    WATCHDOG_ENABLED.store(false, Ordering::Release);
    LAST_HOOK_TICK.store(0, Ordering::Relaxed);
    LAST_RAW_KEY_TICK.store(0, Ordering::Relaxed);

    // 1) 兜底监控线程（EVENT_SYSTEM_FOREGROUND 事件驱动主路径之外，每秒校验安全桌面与 Raw Input 看门狗）
    {
        let guard_ctx = guard_ctx.clone();
        let stop_flag = stop_flag.clone();
        let _ = thread::Builder::new()
            .name("nookim-keymap-guard".into())
            .spawn(move || {
                while !stop_flag.load(Ordering::Relaxed) {
                    let should_be_active = evaluate_and_apply_foreground(&guard_ctx, None);

                    let dropped = SEND_INPUT_DROP_COUNT.swap(0, Ordering::Relaxed);
                    if dropped > 0 {
                        emit_status(&format!("STATUS:LOG:SendInput dropped {dropped} event(s)"));
                    }

                    if WATCHDOG_ENABLED.load(Ordering::Acquire) && should_be_active {
                        let last_raw = LAST_RAW_KEY_TICK.load(Ordering::Relaxed);
                        let last_hook = LAST_HOOK_TICK.load(Ordering::Relaxed);
                        if last_raw != 0 && last_hook != 0 {
                            let delta = last_raw.wrapping_sub(last_hook) as i32;
                            if delta > HOOK_WATCHDOG_THRESHOLD_MS
                                && HOOK_ACTIVE.load(Ordering::Acquire)
                                && !is_desktop_locked_or_uac()
                            {
                                let now = unsafe { GetTickCount() };
                                LAST_HOOK_TICK.store(now, Ordering::Relaxed);
                                let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
                                if tid != 0 {
                                    unsafe {
                                        PostThreadMessageW(tid, WM_WORKER_REINSTALL_HOOK, 0, 0);
                                    }
                                }
                            }
                        }
                    }

                    thread::sleep(Duration::from_millis(1000));
                }
            });
    }

    // 2) 启动 stdin 控制指令线程（与主进程轻量管道通信；父进程断管时自动退出）
    {
        let guard_ctx = guard_ctx.clone();
        let stop_flag = stop_flag.clone();
        let _ = thread::Builder::new()
            .name("nookim-keymap-ipc".into())
            .spawn(move || {
                let stdin = io::stdin();
                for line in stdin.lock().lines() {
                    let Ok(cmd) = line else {
                        break;
                    };
                    let cmd = cmd.trim();
                    if cmd == "CMD:PAUSE" {
                        guard_ctx.user_paused.store(true, Ordering::SeqCst);
                        HOOK_ACTIVE.store(false, Ordering::SeqCst);
                        let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
                        if tid != 0 {
                            unsafe {
                                PostThreadMessageW(tid, WM_WORKER_FLUSH, 0, 0);
                            }
                        }
                    } else if cmd == "CMD:RESUME" {
                        guard_ctx.user_paused.store(false, Ordering::SeqCst);
                        let _ = evaluate_and_apply_foreground(&guard_ctx, None);
                    } else if let Some(rest) = cmd.strip_prefix("CMD:EXCLUDE:") {
                        let parsed: Vec<String> = rest
                            .split(';')
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if let Ok(mut guard) = guard_ctx.excluded_apps.lock() {
                            *guard = parsed;
                        }
                        let _ = evaluate_and_apply_foreground(&guard_ctx, None);
                    } else if cmd == "CMD:STOP" {
                        break;
                    }
                }
                stop_flag.store(true, Ordering::SeqCst);
                let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
                if tid != 0 {
                    unsafe {
                        PostThreadMessageW(tid, WM_WORKER_EXIT, 0, 0);
                    }
                }
            });
    }

    // 3) 安装 WH_KEYBOARD_LL 低级键盘钩子并运行消息循环
    unsafe {
        let hmod = GetModuleHandleW(null());
        let mut hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0);
        if hook.is_null() {
            emit_status("STATUS:FAULTED:SetWindowsHookExW failed");
            return;
        }
        let now = GetTickCount();
        LAST_HOOK_TICK.store(now, Ordering::Relaxed);
        LAST_RAW_KEY_TICK.store(now, Ordering::Relaxed);

        let raw_hwnd = setup_raw_input_watchdog(hmod);
        let fg_hook = SetWinEventHook(
            EVENT_SYSTEM_FOREGROUND,
            EVENT_SYSTEM_FOREGROUND,
            null_mut(),
            Some(foreground_event_cb),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        emit_status("STATUS:ACTIVE");

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_WORKER_FLUSH {
                ENGINE.with(|cell| {
                    let flush = cell.borrow_mut().flush_all_synthetic();
                    send_synth_events(&flush);
                });
            } else if msg.message == WM_WORKER_REINSTALL_HOOK {
                ENGINE.with(|cell| {
                    let flush = cell.borrow_mut().flush_all_synthetic();
                    send_synth_events(&flush);
                });
                if !hook.is_null() {
                    UnhookWindowsHookEx(hook);
                }
                let new_hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0);
                if new_hook.is_null() {
                    hook = null_mut();
                    emit_status("STATUS:FAULTED:SetWindowsHookExW reinstall failed");
                    PostQuitMessage(1);
                } else {
                    hook = new_hook;
                    let reinstall_tick = GetTickCount();
                    LAST_HOOK_TICK.store(reinstall_tick, Ordering::Relaxed);
                    LAST_RAW_KEY_TICK.store(reinstall_tick, Ordering::Relaxed);
                    emit_status("STATUS:LOG:watchdog reinstalled WH_KEYBOARD_LL hook");
                }
            } else if msg.message == WM_WORKER_EXIT {
                ENGINE.with(|cell| {
                    let flush = cell.borrow_mut().flush_all_synthetic();
                    send_synth_events(&flush);
                });
                PostQuitMessage(0);
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        if !fg_hook.is_null() {
            let _ = UnhookWinEvent(fg_hook);
        }
        WATCHDOG_ENABLED.store(false, Ordering::Release);
        if !raw_hwnd.is_null() {
            DestroyWindow(raw_hwnd);
        }
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }

    stop_flag.store(true, Ordering::SeqCst);
    send_emergency_modifier_release();
    if EMERGENCY_TRIGGERED.load(Ordering::SeqCst) {
        emit_status("STATUS:EMERGENCY_STOPPED");
    }
}

fn evaluate_and_apply_foreground(ctx: &GuardContext, target_hwnd: Option<HWND>) -> bool {
    let (should_be_active, status_line) = if ctx.user_paused.load(Ordering::Relaxed) {
        (false, "STATUS:PAUSED".to_string())
    } else if is_desktop_locked_or_uac() {
        (false, "STATUS:SUSPENDED_ELEVATED".to_string())
    } else {
        let mut front = match target_hwnd {
            Some(hwnd) if !hwnd.is_null() => snapshot_window_by_hwnd_win32(hwnd),
            _ => snapshot_frontmost_win32(),
        };
        if front.app_name.eq_ignore_ascii_case("ApplicationFrameHost.exe")
            && let Some(raw_hwnd) = front.window_id
            && let Some(host_pid) = front.pid
            && let Some(real_pid) = resolve_uwp_core_window_pid(raw_hwnd as usize as HWND, host_pid)
        {
            let (real_name, real_priv) = inspect_pid_win32(real_pid);
            front.pid = Some(real_pid);
            front.app_name = real_name;
            front.privilege = real_priv;
        }

        if front.privilege == TargetPrivilege::Elevated {
            (false, "STATUS:SUSPENDED_ELEVATED".to_string())
        } else {
            let app_lower = front.app_name.to_ascii_lowercase();
            let is_excluded = ctx
                .excluded_apps
                .lock()
                .ok()
                .is_some_and(|list| list.iter().any(|e| e == &app_lower));
            if is_excluded {
                (false, format!("STATUS:SUSPENDED_APP:{}", front.app_name))
            } else {
                (true, "STATUS:ACTIVE".to_string())
            }
        }
    };

    let prev_active = HOOK_ACTIVE.swap(should_be_active, Ordering::SeqCst);
    if prev_active && !should_be_active {
        let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
        if tid != 0 {
            unsafe {
                PostThreadMessageW(tid, WM_WORKER_FLUSH, 0, 0);
            }
        }
    }

    if let Ok(mut last) = ctx.last_status.lock()
        && *last != status_line
    {
        emit_status(&status_line);
        *last = status_line;
    }

    should_be_active
}

struct UwpChildSearch {
    host_pid: u32,
    found_pid: Option<u32>,
}

fn resolve_uwp_core_window_pid(hwnd: HWND, host_pid: u32) -> Option<u32> {
    if hwnd.is_null() {
        return None;
    }
    let mut search = UwpChildSearch {
        host_pid,
        found_pid: None,
    };
    unsafe {
        let _ = EnumChildWindows(
            hwnd,
            Some(enum_uwp_child_cb),
            (&mut search as *mut UwpChildSearch) as LPARAM,
        );
    }
    search.found_pid
}

unsafe extern "system" fn enum_uwp_child_cb(hwnd: HWND, lparam: LPARAM) -> i32 {
    let search = unsafe { &mut *(lparam as *mut UwpChildSearch) };
    let mut class_buf = [0u16; 64];
    let len = unsafe { GetClassNameW(hwnd, class_buf.as_mut_ptr(), class_buf.len() as i32) };
    if len > 0 {
        let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
        if class_name == "Windows.UI.Core.CoreWindow" {
            let mut pid: u32 = 0;
            unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
            if pid != 0 && pid != search.host_pid {
                search.found_pid = Some(pid);
                return 0;
            }
        }
    }
    1
}

unsafe extern "system" fn foreground_event_cb(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND
        && !hwnd.is_null()
        && let Some(ctx) = GUARD_CTX.get()
    {
        let _ = evaluate_and_apply_foreground(ctx, Some(hwnd));
    }
}

unsafe fn setup_raw_input_watchdog(hmod: windows_sys::Win32::Foundation::HMODULE) -> HWND {
    unsafe {
        let class_w = to_wide(RAW_INPUT_WINDOW_CLASS);
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(raw_input_wnd_proc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hmod,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_w.as_ptr(),
        };
        RegisterClassW(&wc);

        let raw_hwnd = CreateWindowExW(
            0,
            class_w.as_ptr(),
            class_w.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            hmod,
            null(),
        );
        if raw_hwnd.is_null() {
            emit_status("STATUS:LOG:raw input message window create failed; watchdog disabled");
            return null_mut();
        }

        let rid = RAWINPUTDEVICE {
            usUsagePage: 0x01,
            usUsage: 0x06,
            dwFlags: RIDEV_INPUTSINK,
            hwndTarget: raw_hwnd,
        };
        if RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) == 0 {
            DestroyWindow(raw_hwnd);
            emit_status("STATUS:LOG:RegisterRawInputDevices failed; watchdog disabled");
            return null_mut();
        }

        WATCHDOG_ENABLED.store(true, Ordering::Release);
        raw_hwnd
    }
}

unsafe extern "system" fn raw_input_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        let mut raw: RAWINPUT = unsafe { std::mem::zeroed() };
        let mut size = std::mem::size_of::<RAWINPUT>() as u32;
        let copied = unsafe {
            GetRawInputData(
                lparam as HRAWINPUT,
                RID_INPUT,
                (&mut raw as *mut RAWINPUT).cast(),
                &mut size,
                std::mem::size_of::<RAWINPUTHEADER>() as u32,
            )
        };
        if copied != u32::MAX
            && copied >= std::mem::size_of::<RAWINPUTHEADER>() as u32
            && raw.header.dwType == RIM_TYPEKEYBOARD
        {
            let kb = unsafe { raw.data.keyboard };
            if kb.ExtraInformation != NOOKIM_INJECT_EXTRA_INFO as u32 {
                LAST_RAW_KEY_TICK.store(unsafe { GetTickCount() }, Ordering::Relaxed);
            }
        }
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    LAST_HOOK_TICK.store(unsafe { GetTickCount() }, Ordering::Relaxed);

    if code < 0 {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }

    let kb = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };

    // 1) 放行所有 Nookim 自注入按键与外部注入按键（防循环重入，兼容 Auto-Paste）
    if kb.dwExtraInfo == NOOKIM_INJECT_EXTRA_INFO || (kb.flags & LLKHF_INJECTED) != 0 {
        return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) };
    }

    let msg = wparam as u32;
    let is_down = match msg {
        WM_KEYDOWN | WM_SYSKEYDOWN => true,
        WM_KEYUP | WM_SYSKEYUP => false,
        _ => return unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) },
    };

    let vk = kb.vkCode as u16;
    let active = HOOK_ACTIVE.load(Ordering::Relaxed);

    let decision = ENGINE.with(|cell| cell.borrow_mut().process_key(vk, is_down, active));

    match decision {
        KeyDecision::PassThrough => unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) },
        KeyDecision::Swallow => 1,
        KeyDecision::Inject(events) => {
            send_synth_events(&events);
            1
        }
        KeyDecision::EmergencyStop(flush) => {
            send_synth_events(&flush);
            send_emergency_modifier_release();
            EMERGENCY_TRIGGERED.store(true, Ordering::SeqCst);
            let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
            if tid != 0 {
                unsafe {
                    PostThreadMessageW(tid, WM_WORKER_EXIT, 0, 0);
                }
            }
            1
        }
    }
}

fn send_synth_events(events: &[SynthKeyEvent]) {
    if events.is_empty() {
        return;
    }
    let inputs: Vec<INPUT> = events
        .iter()
        .map(|ev| {
            let mut flags = 0u32;
            if ev.key_up {
                flags |= KEYEVENTF_KEYUP;
            }
            if ev.extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: ev.vk,
                        wScan: unsafe { MapVirtualKeyW(u32::from(ev.vk), MAPVK_VK_TO_VSC) } as u16,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: NOOKIM_INJECT_EXTRA_INFO,
                    },
                },
            }
        })
        .collect();

    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        )
    };
    let expected = inputs.len() as u32;
    if sent < expected {
        SEND_INPUT_DROP_COUNT.fetch_add(expected - sent, Ordering::Relaxed);
    }
}

fn send_emergency_modifier_release() {
    let release = [
        SynthKeyEvent::up(VK_LCONTROL),
        SynthKeyEvent::up(VK_LMENU),
        SynthKeyEvent::up(VK_LSHIFT),
    ];
    send_synth_events(&release);
}

fn is_desktop_locked_or_uac() -> bool {
    unsafe {
        let hdesk = OpenInputDesktop(0, 0, 0x0001); // DESKTOP_READOBJECTS
        if hdesk.is_null() {
            true
        } else {
            CloseDesktop(hdesk);
            false
        }
    }
}

fn emit_status(line: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}
