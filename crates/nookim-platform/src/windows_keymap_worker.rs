use std::cell::RefCell;
use std::io::{self, BufRead, Write};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use nookim_sdk::TargetPrivilege;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, MSG,
    PostQuitMessage, PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WM_APP, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

use crate::NOOKIM_INJECT_EXTRA_INFO;
use crate::keymap_engine::{
    KeyDecision, MacKeymapEngine, SynthKeyEvent, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
};
use crate::windows::snapshot_frontmost_win32;

const WM_WORKER_FLUSH: u32 = WM_APP + 101;
const WM_WORKER_EXIT: u32 = WM_APP + 102;

/// 供 `WH_KEYBOARD_LL` 回调在 1ns 内读取的原子总开关（零锁、零 I/O）。
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(true);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static EMERGENCY_TRIGGERED: AtomicBool = AtomicBool::new(false);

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

    let user_paused = Arc::new(AtomicBool::new(false));
    let excluded_apps = Arc::new(Mutex::new(
        initial_excluded
            .into_iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>(),
    ));
    let stop_flag = Arc::new(AtomicBool::new(false));

    let hook_tid = unsafe { GetCurrentThreadId() };
    HOOK_THREAD_ID.store(hook_tid, Ordering::SeqCst);
    HOOK_ACTIVE.store(true, Ordering::SeqCst);
    EMERGENCY_TRIGGERED.store(false, Ordering::SeqCst);

    // 1) 启动前序窗口与锁屏监控线程（绝不在键盘钩子回调里调用任何系统查询）
    {
        let user_paused = user_paused.clone();
        let excluded_apps = excluded_apps.clone();
        let stop_flag = stop_flag.clone();
        let _ = thread::Builder::new()
            .name("nookim-keymap-guard".into())
            .spawn(move || {
                let mut last_status = String::new();
                while !stop_flag.load(Ordering::Relaxed) {
                    let (should_be_active, status_line) = if user_paused.load(Ordering::Relaxed) {
                        (false, "STATUS:PAUSED".to_string())
                    } else if is_desktop_locked_or_uac() {
                        (false, "STATUS:SUSPENDED_ELEVATED".to_string())
                    } else {
                        let front = snapshot_frontmost_win32();
                        if front.privilege == TargetPrivilege::Elevated {
                            (false, "STATUS:SUSPENDED_ELEVATED".to_string())
                        } else {
                            let app_lower = front.app_name.to_ascii_lowercase();
                            let is_excluded = excluded_apps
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
                        // 从启用切到挂起/暂停时立刻要求钩子线程释放一切合成按键，彻底防卡键
                        let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
                        if tid != 0 {
                            unsafe {
                                PostThreadMessageW(tid, WM_WORKER_FLUSH, 0, 0);
                            }
                        }
                    }

                    if status_line != last_status {
                        emit_status(&status_line);
                        last_status = status_line;
                    }

                    thread::sleep(Duration::from_millis(120));
                }
            });
    }

    // 2) 启动 stdin 控制指令线程（与主进程轻量管道通信；父进程断管时自动退出）
    {
        let user_paused = user_paused.clone();
        let excluded_apps = excluded_apps.clone();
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
                        user_paused.store(true, Ordering::SeqCst);
                        HOOK_ACTIVE.store(false, Ordering::SeqCst);
                        let tid = HOOK_THREAD_ID.load(Ordering::SeqCst);
                        if tid != 0 {
                            unsafe {
                                PostThreadMessageW(tid, WM_WORKER_FLUSH, 0, 0);
                            }
                        }
                    } else if cmd == "CMD:RESUME" {
                        user_paused.store(false, Ordering::SeqCst);
                    } else if let Some(rest) = cmd.strip_prefix("CMD:EXCLUDE:") {
                        let parsed: Vec<String> = rest
                            .split(';')
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                            .collect();
                        if let Ok(mut guard) = excluded_apps.lock() {
                            *guard = parsed;
                        }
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
        let hook: HHOOK = SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), hmod, 0);
        if hook.is_null() {
            emit_status("STATUS:FAULTED:SetWindowsHookExW failed");
            return;
        }
        emit_status("STATUS:ACTIVE");

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_WORKER_FLUSH {
                ENGINE.with(|cell| {
                    let flush = cell.borrow_mut().flush_all_synthetic();
                    send_synth_events(&flush);
                });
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

        UnhookWindowsHookEx(hook);
    }

    stop_flag.store(true, Ordering::SeqCst);
    send_emergency_modifier_release();
    if EMERGENCY_TRIGGERED.load(Ordering::SeqCst) {
        emit_status("STATUS:EMERGENCY_STOPPED");
    }
}

unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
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
                        wScan: 0,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: NOOKIM_INJECT_EXTRA_INFO,
                    },
                },
            }
        })
        .collect();

    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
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
