#![cfg_attr(windows, windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use mod_calculator::CalculatorModule;
use mod_clipboard::ClipboardModule;
use mod_config_sync::{ConfigSyncHandle, ConfigSyncModule};
use mod_launcher::{LauncherModule, QuicklinkItem, WorkspaceItem};
use mod_lexicon::{LexiconHandle, LexiconModule};
use mod_model_hub::{ModelHubHandle, ModelMirror};
use mod_ocr_translate::{OcrTranslateHandle, OcrTranslateModule};
use mod_peer_link::{PeerLinkConfig, PeerLinkHandle, PeerLinkModule, run_proxy_command_tunnel};
use mod_proc::ProcModule;
use mod_quick_run::QuickRunModule;
use mod_scratchpad::{ScratchpadHandle, ScratchpadModule};
use mod_screenshot::ScreenshotModule;
use mod_snippets::{SnippetsHandle, SnippetsModule};
use mod_ssh::SshModule;
use mod_stash::StashModule;
use mod_system_doctor::SystemDoctorModule;
use mod_window_mgr::{WindowMgrHandle, WindowMgrModule};
use nookim_kernel::{
    ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_SCREENSHOT_CAPTURE, ActionRegistry,
    ConfigService, HotkeyRegistry, LogicalWorkspace, ModuleState, ModuleSupervisor,
    SHARED_CONFIG_SCHEMA_JSON, ScopedStorage, THEME_SCHEMA_JSON,
};
use nookim_platform::{
    IpcRequest, KeymapHostHandle, acquire_single_instance, create_platform_hal,
    is_autostart_enabled, is_kanata_running, run_keymap_worker_main, send_ipc_request,
    show_system_notification, start_ipc_server, start_platform_daemon,
};
use nookim_sdk::HotkeySpec;
use nookim_shell::{ShellRuntime, ThemeRegistry, run_shell};

fn main() {
    let args: Vec<String> = std::env::args().collect();

    // 独立隔离子进程模式：`nookim-app --worker keymap [--exclude a;b;c]`
    if let Some(pos) = args.iter().position(|a| a == "--worker")
        && args.get(pos + 1).map(String::as_str) == Some("keymap")
    {
        let excluded = args
            .iter()
            .position(|a| a == "--exclude")
            .and_then(|i| args.get(i + 1))
            .map(|raw| {
                raw.split(';')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        run_keymap_worker_main(excluded);
        return;
    }

    if args.iter().any(|a| a == "--doctor") {
        run_doctor();
        return;
    }

    if args.get(1).map(String::as_str) == Some("notify") {
        run_notify_cli(&args[2..]);
        return;
    }

    if args.get(1).map(String::as_str) == Some("ping") {
        run_ping_cli();
        return;
    }

    if args.get(1).map(String::as_str) == Some("proc") {
        run_proc_cli(&args[2..]);
        return;
    }

    if args.get(1).map(String::as_str) == Some("tunnel") {
        run_tunnel_cli(&args[2..]);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--worker")
        && args.get(pos + 1).map(String::as_str) == Some("link")
    {
        run_link_worker_cli();
        return;
    }

    if args.get(1).map(String::as_str) == Some("config") {
        run_config_cli(&args[2..]);
        return;
    }

    if args.get(1).map(String::as_str) == Some("theme") {
        run_theme_cli(&args[2..]);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--export-config") {
        let out_path = args.get(pos + 1).map(PathBuf::from);
        run_export_config(out_path);
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--import-config") {
        let in_path = args.get(pos + 1).map(PathBuf::from);
        run_import_config(in_path);
        return;
    }

    let _single_instance = match acquire_single_instance() {
        Some(guard) => guard,
        None => {
            println!("Nookim is already running; signaled existing instance.");
            return;
        }
    };

    let data_dir = default_data_dir();
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &data_dir.join("config"));
    let db_path = data_dir.join("nookim.db");

    let platform: Arc<dyn nookim_platform::PlatformHal> = Arc::from(create_platform_hal());
    let mut config = ConfigService::load_or_create(&config_dir, platform.os_name())
        .expect("failed to initialize nookim layered config");

    // 首次启动时若本机常用项目目录存在且工作区为空，自动引导填入 1 条示例工作区，开箱可搜
    if config.shared.workspaces.is_empty()
        && let Ok(cwd) = std::env::current_dir()
        && let Some(folder_name) = cwd.file_name().and_then(|s| s.to_str())
    {
        let ws_id = format!("ws.{}", folder_name.to_ascii_lowercase());
        config.shared.workspaces.push(LogicalWorkspace {
            id: ws_id.clone(),
            label: folder_name.to_string(),
            alias: Some("nk".into()),
        });
        config
            .device
            .workspace_paths
            .insert(ws_id, cwd.to_string_lossy().to_string());
        let _ = config.save_all();
    }

    let storage = Arc::new(
        ScopedStorage::open_file(&db_path).expect("failed to initialize nookim sqlite storage"),
    );

    let keymap = Arc::new(KeymapHostHandle::new(
        config.platform.keymap_excluded_apps.clone(),
    ));
    if cfg!(target_os = "windows")
        && config.platform.windows_mac_keymap_enabled
        && !is_kanata_running()
    {
        let _ = keymap.start();
    }

    let (workspaces, quicklinks) = build_launcher_entries(&config);
    let (launcher_module, launcher_handle) = LauncherModule::new(workspaces, quicklinks);
    let (clipboard_module, clipboard_handle) = ClipboardModule::new(
        config.shared.clipboard_smart_suggest,
        config.shared.clipboard_excluded_apps.clone(),
    );

    let window_mgr_handle = WindowMgrHandle::new();
    let window_mgr_module = WindowMgrModule::new(window_mgr_handle.clone());
    let (ssh_module, ssh_handle) = SshModule::new();
    ssh_handle.set_preferred_terminal(config.platform.ssh_terminal_app.clone());
    let scratchpad_handle = ScratchpadHandle::new(storage.clone());
    let scratchpad_module = ScratchpadModule::new();
    let snippets_handle = SnippetsHandle::new(storage.clone());
    let snippets_module = SnippetsModule::new(snippets_handle.clone());
    let (stash_module, stash_handle) = StashModule::new(storage.clone());
    let lexicon_handle = LexiconHandle::new(storage.clone());
    let lexicon_module = LexiconModule::new(lexicon_handle.clone());

    let model_hub = ModelHubHandle::new(data_dir.join("models"), data_dir.join("runtime"));
    model_hub.set_mirror(
        ModelMirror::from_config(&config.shared.ai_model_mirror),
        config.device.ai_custom_mirror_url.clone(),
    );
    let ocr_translate_handle =
        OcrTranslateHandle::new(model_hub.clone(), config.shared.ai_idle_unload_secs);
    let ocr_translate_module = OcrTranslateModule::new(ocr_translate_handle.clone());

    let peer_link_handle = PeerLinkHandle::new(
        storage.clone(),
        PeerLinkConfig {
            device_alias: config.device.device_name.clone(),
            receive_dir: default_downloads_dir(),
            relay_confirm_mb: config.shared.link_relay_confirm_mb,
            custom_relay_url: config.device.link_custom_relay_url.clone(),
            use_os_keychain: true,
        },
    );
    let peer_link_module = PeerLinkModule::new(peer_link_handle.clone());
    let (proc_module, proc_handle) = ProcModule::new_with_handle();

    let config_sync_handle = ConfigSyncHandle::new(
        config_dir.clone(),
        platform.os_name(),
        storage.clone(),
    );
    let config_sync_module = ConfigSyncModule::new(config_sync_handle.clone());

    let mut supervisor =
        ModuleSupervisor::new(storage, platform.clone(), data_dir.join("modules"));
    supervisor.register(Box::new(launcher_module));
    supervisor.register(Box::new(window_mgr_module));
    supervisor.register(Box::new(ssh_module));
    supervisor.register(Box::new(scratchpad_module));
    supervisor.register(Box::new(snippets_module));
    supervisor.register(Box::new(stash_module));
    supervisor.register(Box::new(lexicon_module));
    supervisor.register(Box::new(ocr_translate_module));
    supervisor.register(Box::new(peer_link_module));
    supervisor.register(Box::new(config_sync_module));
    supervisor.register(Box::new(proc_module));
    supervisor.register(Box::new(CalculatorModule::default()));
    supervisor.register(Box::new(clipboard_module));
    supervisor.register(Box::new(ScreenshotModule));
    supervisor.register(Box::new(QuickRunModule::default()));
    supervisor.register(Box::new(SystemDoctorModule::default()));

    let initial_snaps = supervisor.snapshots();
    for snap in &initial_snaps {
        if !snap.manifest.core_locked
            && config
                .platform
                .disabled_modules
                .iter()
                .any(|id| id == snap.manifest.id)
            && snap.state == ModuleState::Active
        {
            let _ = supervisor.disable_module(snap.manifest.id);
        }
    }
    let mut disabled_dirty = false;
    let synced_snaps = supervisor.snapshots();
    for snap in &synced_snaps {
        if !snap.manifest.core_locked
            && snap.state == ModuleState::Disabled
            && !config
                .platform
                .disabled_modules
                .iter()
                .any(|id| id == snap.manifest.id)
        {
            config
                .platform
                .disabled_modules
                .push(snap.manifest.id.to_string());
            disabled_dirty = true;
        }
    }
    if disabled_dirty {
        let _ = config.save_all();
    }

    let actions = ActionRegistry::with_core_defaults();
    let mut hotkeys = HotkeyRegistry::for_current_os(config.platform.windows_mac_keymap_enabled);
    hotkeys.sync_from_actions(&actions, &config.platform.hotkeys);
    for snap in &synced_snaps {
        if !snap.manifest.core_locked && snap.state != ModuleState::Active {
            hotkeys.suspend_module(&actions, snap.manifest.id);
        }
    }

    let is_module_active = |id: &'static str| supervisor.state_of(id) == Some(ModuleState::Active);

    let primary_hk = hotkeys
        .get(ACTION_LAUNCHER_TOGGLE)
        .and_then(|e| e.binding.clone());
    let screenshot_hk = if is_module_active("builtin.screenshot") {
        hotkeys
            .get(ACTION_SCREENSHOT_CAPTURE)
            .and_then(|e| e.binding.clone())
    } else {
        None
    };
    let clipboard_hk = if is_module_active("builtin.clipboard") {
        hotkeys
            .get(ACTION_CLIPBOARD_OPEN)
            .and_then(|e| e.binding.clone())
    } else {
        None
    };
    let fallback_hk = config
        .device
        .fallback_launcher_hotkey
        .as_deref()
        .and_then(HotkeySpec::parse);

    let daemon = Arc::new(start_platform_daemon(
        primary_hk.as_ref(),
        fallback_hk.as_ref(),
        screenshot_hk.as_ref(),
        clipboard_hk.as_ref(),
    ));
    if let Some(conflict) = &daemon.hotkey_status().conflict_note
        && !daemon.hotkey_status().used_fallback
    {
        hotkeys.mark_external_conflict(ACTION_LAUNCHER_TOGGLE, conflict.clone());
    }
    if screenshot_hk.is_some()
        && let Some(conflict) = &daemon.screenshot_hotkey_status().conflict_note
        && !daemon.screenshot_hotkey_status().used_fallback
    {
        hotkeys.mark_external_conflict(ACTION_SCREENSHOT_CAPTURE, conflict.clone());
    }
    if clipboard_hk.is_some()
        && let Some(conflict) = &daemon.clipboard_hotkey_status().conflict_note
        && !daemon.clipboard_hotkey_status().used_fallback
    {
        hotkeys.mark_external_conflict(ACTION_CLIPBOARD_OPEN, conflict.clone());
    }
    if is_module_active("builtin.window_mgr") {
        let window_action_bindings: Vec<(String, Option<HotkeySpec>)> = actions
            .list()
            .into_iter()
            .filter(|spec| spec.id.starts_with("window.") && spec.allow_global_hotkey)
            .map(|spec| {
                let binding = hotkeys.get(&spec.id).and_then(|e| e.binding.clone());
                (spec.id.clone(), binding)
            })
            .collect();
        for (action_id, binding) in window_action_bindings {
            if let Some(spec) = binding.as_ref() {
                let status = daemon.rebind_action_hotkey(&action_id, Some(spec));
                if let Some(conflict) = status.conflict_note {
                    hotkeys.mark_external_conflict(&action_id, conflict);
                }
            }
        }
    }

    let _ipc_server = match start_ipc_server() {
        Ok(handle) => Some(handle),
        Err(err) => {
            eprintln!("nookim ipc listener warning: {err}");
            None
        }
    };

    run_shell(ShellRuntime {
        supervisor: Arc::new(Mutex::new(supervisor)),
        config: Arc::new(Mutex::new(config)),
        actions: Arc::new(Mutex::new(actions)),
        hotkeys: Arc::new(Mutex::new(hotkeys)),
        platform,
        daemon,
        launcher: launcher_handle,
        clipboard: clipboard_handle,
        window_mgr: window_mgr_handle,
        ssh: ssh_handle,
        scratchpad: scratchpad_handle,
        snippets: snippets_handle,
        stash: stash_handle,
        lexicon: lexicon_handle,
        model_hub,
        ocr_translate: ocr_translate_handle,
        peer_link: peer_link_handle,
        proc: proc_handle,
        config_sync: config_sync_handle,
        keymap,
        config_dir,
    });
}

fn build_launcher_entries(config: &ConfigService) -> (Vec<WorkspaceItem>, Vec<QuicklinkItem>) {
    let workspaces = config
        .shared
        .workspaces
        .iter()
        .filter_map(|ws| {
            let local_path = config.device.workspace_paths.get(&ws.id)?.clone();
            Some(WorkspaceItem::new(
                ws.id.clone(),
                ws.label.clone(),
                ws.alias.clone(),
                local_path,
            ))
        })
        .collect();

    let quicklinks = config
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

    (workspaces, quicklinks)
}

fn run_doctor() {
    let hal = create_platform_hal();
    let report = hal.inspect_permissions();
    let front = hal.snapshot_frontmost_window();
    let monitors = hal.list_monitors();
    let data_dir = default_data_dir();
    let scanned_apps = mod_launcher::scanner::scan_installed_apps().len();

    println!("OS: {}", hal.os_name());
    println!("DataDir: {}", data_dir.display());
    println!("AutoStart: {}", is_autostart_enabled());
    println!("KanataRunning: {}", is_kanata_running());
    println!("IndexedApps: {scanned_apps}");
    println!("SecureInputActive: {}", report.secure_input_active);
    println!(
        "Frontmost: {} (pid={:?}, privilege={:?})",
        front.app_name, front.pid, front.privilege
    );
    println!("Monitors ({}):", monitors.len());
    for mon in monitors {
        println!(
            "  - {} [primary={}] work=({}, {}, {}x{}) scale={:.2}x",
            mon.name,
            mon.is_primary,
            mon.work_x,
            mon.work_y,
            mon.work_width,
            mon.work_height,
            mon.scale_factor
        );
    }
    println!("Permissions:");
    for item in report.items {
        println!("  - {:?}: {:?}", item.kind, item.state);
    }
}

fn run_export_config(out_path: Option<PathBuf>) {
    let hal = create_platform_hal();
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &default_data_dir().join("config"));
    let config = match ConfigService::load_or_create(&config_dir, hal.os_name()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("加载配置失败: {err}");
            std::process::exit(1);
        }
    };
    let target = out_path.unwrap_or_else(|| config.default_bundle_path());
    match config.export_bundle_to_file(&target) {
        Ok(summary) => {
            println!("配置包导出成功: {}", summary.path.display());
            println!(
                "  schema=v{} os={} workspaces={} quicklinks={} hotkeys={} (已严格排除 Device 本地路径与 Secrets 密钥)",
                summary.schema_version,
                summary.os,
                summary.workspaces_count,
                summary.quicklinks_count,
                summary.hotkeys_count
            );
        }
        Err(err) => {
            eprintln!("导出配置包失败: {err}");
            std::process::exit(1);
        }
    }
}

fn run_import_config(in_path: Option<PathBuf>) {
    let hal = create_platform_hal();
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &default_data_dir().join("config"));
    let mut config = match ConfigService::load_or_create(&config_dir, hal.os_name()) {
        Ok(c) => c,
        Err(err) => {
            eprintln!("加载配置失败: {err}");
            std::process::exit(1);
        }
    };
    let target = in_path.unwrap_or_else(|| config.default_bundle_path());
    match config.import_bundle_from_file(&target) {
        Ok(report) => {
            println!("配置包导入成功: {}", target.display());
            if report.missing_workspace_bindings.is_empty() {
                println!("  所有逻辑工作区均已绑定本机目录。");
            } else {
                println!(
                    "  以下逻辑工作区需要在本机设置中心「同步与数据」重绑本地路径 ({} 个):",
                    report.missing_workspace_bindings.len()
                );
                for ws in &report.missing_workspace_bindings {
                    println!("    - {ws}");
                }
            }
        }
        Err(err) => {
            eprintln!("导入配置包失败: {err}");
            std::process::exit(1);
        }
    }
}

fn run_notify_cli(args: &[String]) {
    let mut title: Option<String> = None;
    let mut subtitle: Option<String> = None;
    let mut body = String::new();
    let mut url: Option<String> = None;
    let mut json_out = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--title" | "-t" => {
                title = args.get(i + 1).cloned();
                i += 2;
            }
            "--subtitle" | "-s" => {
                subtitle = args.get(i + 1).cloned();
                i += 2;
            }
            "--body" | "-b" | "--message" | "-m" => {
                if let Some(v) = args.get(i + 1) {
                    body = v.clone();
                }
                i += 2;
            }
            "--url" | "-u" => {
                url = args.get(i + 1).cloned();
                i += 2;
            }
            "--json" => {
                json_out = true;
                i += 1;
            }
            other if title.is_none() && !other.starts_with('-') => {
                title = Some(other.to_string());
                i += 1;
            }
            other if body.is_empty() && !other.starts_with('-') => {
                body = other.to_string();
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    let Some(title) = title.filter(|s| !s.trim().is_empty()) else {
        eprintln!("用法: nookim notify --title <标题> [--body <正文>] [--subtitle <副标题>] [--url <链接>] [--json]");
        std::process::exit(2);
    };

    let req = IpcRequest::Notify {
        title: title.clone(),
        subtitle: subtitle.clone(),
        body: body.clone(),
        url: url.clone(),
    };

    match send_ipc_request(&req) {
        Ok(resp) if resp.ok => {
            if json_out {
                println!(
                    "{{\"ok\":true,\"via\":\"{}\"}}",
                    resp.delivered_via.as_deref().unwrap_or("ipc")
                );
            } else {
                println!("已通过桌角发送通知: {title}");
            }
        }
        _ => match show_system_notification(&title, subtitle.as_deref(), &body, url.as_deref()) {
            Ok(()) => {
                if json_out {
                    println!("{{\"ok\":true,\"via\":\"direct\"}}");
                } else {
                    println!("桌角未运行，已直接发送系统通知: {title}");
                }
            }
            Err(err) => {
                if json_out {
                    eprintln!("{{\"ok\":false,\"error\":\"{}\"}}", err.to_string().replace('"', "'"));
                } else {
                    eprintln!("发送通知失败: {err}");
                }
                std::process::exit(1);
            }
        },
    }
}

fn run_ping_cli() {
    match send_ipc_request(&IpcRequest::Ping) {
        Ok(resp) if resp.ok => {
            println!(
                "pong (version={})",
                resp.version.as_deref().unwrap_or("unknown")
            );
        }
        Ok(resp) => {
            eprintln!(
                "nookim ipc error: {}",
                resp.message.as_deref().unwrap_or("unknown")
            );
            std::process::exit(1);
        }
        Err(err) => {
            eprintln!("nookim 未运行或 IPC 不可达: {err}");
            std::process::exit(1);
        }
    }
}

fn run_proc_cli(args: &[String]) {
    let filter = args
        .first()
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let entries = mod_proc::scan_dev_processes();
    for entry in entries {
        if !filter.is_empty()
            && !entry.ports.iter().any(|p| p.to_string().contains(&filter))
            && !entry.display_name.to_ascii_lowercase().contains(&filter)
            && entry.pid.to_string() != filter
        {
            continue;
        }
        let port_label = if entry.ports.is_empty() {
            "-".into()
        } else {
            entry
                .ports
                .iter()
                .map(|p| format!("http://localhost:{p}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        println!(
            "PID {:<7} {:<28} {:<30} {:.0} MB",
            entry.pid, entry.display_name, port_label, entry.memory_mb
        );
    }
}

fn run_tunnel_cli(args: &[String]) {
    let mut peer: Option<String> = None;
    let mut port: u16 = 22;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--peer" => {
                peer = args.get(i + 1).cloned();
                i += 2;
            }
            "--port" => {
                if let Some(p) = args.get(i + 1).and_then(|s| s.parse::<u16>().ok()) {
                    port = p;
                }
                i += 2;
            }
            _ => i += 1,
        }
    }
    let Some(peer) = peer.filter(|s| !s.trim().is_empty()) else {
        eprintln!("用法: nookim-app tunnel --peer <设备别名或NodeId> [--port 22]");
        std::process::exit(2);
    };
    let data_dir = default_data_dir();
    let storage = ScopedStorage::open_file(&data_dir.join("nookim.db"))
        .ok()
        .map(Arc::new);
    let custom_relay = ConfigService::load_or_create(data_dir.join("config"), std::env::consts::OS)
        .ok()
        .and_then(|c| c.device.link_custom_relay_url);
    if let Err(err) = run_proxy_command_tunnel(&peer, port, storage, custom_relay) {
        eprintln!("隧道连接失败: {err}");
        std::process::exit(1);
    }
}

fn run_link_worker_cli() {
    let data_dir = default_data_dir();
    let Ok(storage) = ScopedStorage::open_file(&data_dir.join("nookim.db")) else {
        eprintln!("无法打开数据库");
        std::process::exit(1);
    };
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &data_dir.join("config"));
    let config = ConfigService::load_or_create(&config_dir, std::env::consts::OS).ok();
    let handle = PeerLinkHandle::new(
        Arc::new(storage),
        PeerLinkConfig {
            device_alias: config
                .as_ref()
                .map(|c| c.device.device_name.clone())
                .unwrap_or_else(|| "nookim".into()),
            receive_dir: default_downloads_dir(),
            relay_confirm_mb: config
                .as_ref()
                .map(|c| c.shared.link_relay_confirm_mb)
                .unwrap_or(20),
            custom_relay_url: config.and_then(|c| c.device.link_custom_relay_url),
            use_os_keychain: true,
        },
    );
    if let Err(err) = handle.start_daemon() {
        eprintln!("统一互联 Worker 启动失败: {err}");
        std::process::exit(1);
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn default_downloads_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join("Downloads").join("Nookim");
        }
        default_data_dir().join("downloads")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join("Downloads").join("Nookim")
        } else {
            default_data_dir().join("downloads")
        }
    }
}

fn run_config_cli(args: &[String]) {
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &default_data_dir().join("config"));
    let sub = args.first().map(String::as_str).unwrap_or("path");
    match sub {
        "path" => {
            println!("{}", config_dir.display());
        }
        "schema" => {
            let which = args.get(1).map(String::as_str).unwrap_or("shared");
            if which == "theme" {
                println!("{THEME_SCHEMA_JSON}");
            } else {
                println!("{SHARED_CONFIG_SCHEMA_JSON}");
            }
        }
        "show" => {
            let hal = create_platform_hal();
            match ConfigService::load_or_create(&config_dir, hal.os_name()) {
                Ok(cfg) => {
                    let payload = serde_json::json!({
                        "config_dir": config_dir.to_string_lossy(),
                        "shared": cfg.shared,
                        "platform": cfg.platform,
                        "device": cfg.device,
                    });
                    if let Ok(pretty) = serde_json::to_string_pretty(&payload) {
                        println!("{pretty}");
                    }
                }
                Err(err) => {
                    eprintln!("加载配置失败: {err}");
                    std::process::exit(1);
                }
            }
        }
        _ => {
            eprintln!("用法: nookim-app config [path|show|schema [shared|theme]]");
            std::process::exit(2);
        }
    }
}

fn run_theme_cli(args: &[String]) {
    let config_dir = default_config_dir();
    ConfigService::migrate_legacy_dir_if_needed(&config_dir, &default_data_dir().join("config"));
    let sub = args.first().map(String::as_str).unwrap_or("list");
    match sub {
        "list" => {
            let reg = ThemeRegistry::load(&config_dir);
            let items: Vec<_> = reg
                .entries()
                .iter()
                .map(|e| {
                    serde_json::json!({
                        "id": e.id,
                        "name": e.name,
                        "description": e.description,
                        "base": if e.is_dark { "dark" } else { "light" },
                        "custom": e.is_custom,
                        "icon_pack": e.icon_pack,
                    })
                })
                .collect();
            let payload = serde_json::json!({
                "themes_dir": config_dir.join("themes").to_string_lossy(),
                "icons_dir": config_dir.join("icons").to_string_lossy(),
                "themes": items,
            });
            if let Ok(pretty) = serde_json::to_string_pretty(&payload) {
                println!("{pretty}");
            }
        }
        _ => {
            eprintln!("用法: nookim-app theme list");
            std::process::exit(2);
        }
    }
}

fn default_config_dir() -> PathBuf {
    if let Ok(custom) = std::env::var("NOOKIM_HOME")
        && !custom.trim().is_empty()
    {
        return PathBuf::from(custom.trim());
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join(".nookim");
        }
        default_data_dir().join("config")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".nookim")
        } else {
            default_data_dir().join("config")
        }
    }
}

fn default_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local_app_data).join("Nookim");
        }
        if let Ok(profile) = std::env::var("USERPROFILE") {
            return PathBuf::from(profile).join(".nookim");
        }
        PathBuf::from(".nookim-data")
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Ok(home) = std::env::var("HOME") {
            PathBuf::from(home).join(".local/share/nookim")
        } else {
            PathBuf::from(".nookim-data")
        }
    }
}
