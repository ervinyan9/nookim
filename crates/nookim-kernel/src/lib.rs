pub mod action_registry;
pub mod config;
pub mod guardrails;
pub mod hotkey_registry;
pub mod router;
pub mod storage;
pub mod supervisor;
pub mod sync_io;

pub use action_registry::{
    ACTION_APP_QUIT, ACTION_CLIPBOARD_OPEN, ACTION_LAUNCHER_TOGGLE, ACTION_LEXICON_OPEN,
    ACTION_SCREENSHOT_CAPTURE, ACTION_SETTINGS_OPEN, ACTION_THEME_TOGGLE, ActionRegistry,
};
pub use config::{
    AdvancedUiConfig, CONFIG_SCHEMA_VERSION, ConfigError, ConfigExportBundle, ConfigResult,
    ConfigService, DeviceConfig, ImportReport, LexiconPreset, LexiconProviderModelsConfig,
    LogicalWorkspace, PlatformConfig, Quicklink, SHARED_CONFIG_SCHEMA_JSON, SharedConfig,
    THEME_SCHEMA_JSON, default_lexicon_default_preset, default_lexicon_familiar_domains,
    default_lexicon_presets, default_lexicon_provider,
};
pub use guardrails::{MAX_CLIPBOARD_SAMPLE_BYTES, build_clipboard_sample, looks_like_secret};
pub use hotkey_registry::{HotkeyEntry, HotkeyRegistry};
pub use router::fuzzy_match_score;
pub use storage::ScopedStorage;
pub use supervisor::{ModuleSnapshot, ModuleState, ModuleSupervisor};
pub use sync_io::{
    BundlePreview, DEFAULT_BUNDLE_FILENAME, ExportSummary, UnresolvedWorkspaceInfo,
    detect_candidate_dirs, detect_candidate_dirs_in_roots,
};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use nookim_platform::create_platform_hal;
    use nookim_sdk::{
        Action, ActionOutcome, ActionSpec, Capability, HotkeyConflictKind, HotkeyRegistrationState,
        HotkeySpec, McpExposurePolicy, ModuleContext, ModuleManifest, ModuleResult, NookimModule,
        Payload, QueryContext, QueryHit, RowSignal, SupportedOs, ToolSpec,
    };

    use super::*;

    struct HealthyModule {
        manifest: ModuleManifest,
    }

    impl HealthyModule {
        fn new() -> Self {
            Self {
                manifest: ModuleManifest {
                    id: "test.healthy",
                    name: "健康模块",
                    icon: "bolt",
                    triggers: &["ok"],
                    capabilities: &[Capability::OpenUrl],
                    required_permissions: &[],
                    supported_os: SupportedOs::All,
                    default_enabled: true,
                    core_locked: false,
                    mcp_policy: McpExposurePolicy::Disabled,
                },
            }
        }
    }

    impl NookimModule for HealthyModule {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }

        fn query(&self, _input: &QueryContext) -> Vec<QueryHit> {
            vec![QueryHit {
                module_id: self.manifest.id.into(),
                id: "item-1".into(),
                icon: "bolt".into(),
                icon_image: None,
                title: "健康测试项".into(),
                meta: None,
                inline_answer: None,
                score: 100,
                signal: RowSignal::Ok,
                primary_action: Action {
                    id: "run".into(),
                    label: "执行".into(),
                    icon: "play".into(),
                    shortcut: None,
                    requires_confirmation: false,
                },
                secondary_actions: vec![],
            }]
        }

        fn execute(
            &self,
            _action_id: &str,
            _payload: Payload,
            _ctx: &ModuleContext,
        ) -> ModuleResult<ActionOutcome> {
            Ok(ActionOutcome::StatusHint("healthy_ok".into()))
        }

        fn tools(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "secret_tool".into(),
                description: "must not be exposed when policy is Disabled".into(),
                input_schema: serde_json::json!({}),
                policy: McpExposurePolicy::ReadSafe,
            }]
        }
    }

    struct PanickingModule {
        manifest: ModuleManifest,
    }

    impl PanickingModule {
        fn new() -> Self {
            Self {
                manifest: ModuleManifest {
                    id: "test.panicker",
                    name: "故障模拟模块",
                    icon: "warn",
                    triggers: &["boom"],
                    capabilities: &[],
                    required_permissions: &[],
                    supported_os: SupportedOs::All,
                    default_enabled: true,
                    core_locked: false,
                    mcp_policy: McpExposurePolicy::Disabled,
                },
            }
        }
    }

    impl NookimModule for PanickingModule {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }

        fn query(&self, _input: &QueryContext) -> Vec<QueryHit> {
            panic!("simulated module crash");
        }
    }

    #[test]
    fn fault_isolation_and_dynamic_toggle_work() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let platform: Arc<dyn nookim_platform::PlatformHal> = Arc::from(create_platform_hal());
        let mut sup = ModuleSupervisor::new(storage, platform, PathBuf::from("/tmp/nookim-test"));

        sup.register(Box::new(HealthyModule::new()));
        sup.register(Box::new(PanickingModule::new()));

        let hits = sup.query("jiankang", None);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].module_id, "test.healthy");
        assert!(matches!(
            sup.state_of("test.panicker"),
            Some(ModuleState::Faulted(_))
        ));
        assert_eq!(sup.state_of("test.healthy"), Some(ModuleState::Active));

        sup.disable_module("test.healthy").unwrap();
        assert_eq!(sup.state_of("test.healthy"), Some(ModuleState::Disabled));
        assert!(sup.query("jiankang", None).is_empty());

        assert!(sup.exposed_mcp_tools().is_empty());
    }

    #[test]
    fn secret_guard_and_storage_namespace_isolation() {
        let sample = build_clipboard_sample("sk-live-1234567890abcdef1234567890", "text/plain");
        assert!(sample.contains_secret);
        assert!(!sample.truncated);

        let safe = build_clipboard_sample("hello nookim", "text/plain");
        assert!(!safe.contains_secret);

        let storage = ScopedStorage::open_in_memory().unwrap();
        storage.put_kv("mod.a", "token", "alpha").unwrap();
        storage.put_kv("mod.b", "token", "beta").unwrap();
        assert_eq!(
            storage.get_kv("mod.a", "token").unwrap().as_deref(),
            Some("alpha")
        );
        assert_eq!(
            storage.get_kv("mod.b", "token").unwrap().as_deref(),
            Some("beta")
        );
    }

    struct MacOnlyModule {
        manifest: ModuleManifest,
    }

    impl MacOnlyModule {
        fn new() -> Self {
            Self {
                manifest: ModuleManifest {
                    id: "test.mac_only",
                    name: "仅 macOS 模块",
                    icon: "mac",
                    triggers: &[],
                    capabilities: &[],
                    required_permissions: &[],
                    supported_os: SupportedOs::MacOsOnly,
                    default_enabled: true,
                    core_locked: false,
                    mcp_policy: McpExposurePolicy::Disabled,
                },
            }
        }
    }

    impl NookimModule for MacOnlyModule {
        fn manifest(&self) -> &ModuleManifest {
            &self.manifest
        }
    }

    #[test]
    fn supported_os_gating_prevents_enabling_foreign_module() {
        let storage = Arc::new(ScopedStorage::open_in_memory().unwrap());
        let platform: Arc<dyn nookim_platform::PlatformHal> = Arc::from(create_platform_hal());
        let is_macos = platform.os_name().eq_ignore_ascii_case("macos");
        let mut sup = ModuleSupervisor::new(storage, platform, PathBuf::from("/tmp/nookim-test"));
        sup.register(Box::new(MacOnlyModule::new()));

        if is_macos {
            assert_eq!(sup.state_of("test.mac_only"), Some(ModuleState::Active));
        } else {
            assert_eq!(
                sup.state_of("test.mac_only"),
                Some(ModuleState::UnsupportedOs)
            );
            assert!(sup.enable_module("test.mac_only").is_err());
        }
    }

    #[test]
    fn hotkey_registry_enforces_four_layer_conflicts_and_module_suspend() {
        let mut actions = ActionRegistry::with_core_defaults_for_os(false);
        actions.register(ActionSpec {
            id: "clipboard.open".into(),
            title: "打开剪贴板".into(),
            module_id: Some("builtin.clipboard".into()),
            default_hotkey: Some("Ctrl+Shift+V".into()),
            allow_global_hotkey: true,
        });

        let mut reg = HotkeyRegistry::new(false, true);
        reg.sync_from_actions(&actions, &std::collections::BTreeMap::new());

        // ① 内部冲突：clipboard.open 尝试绑定已被 launcher.toggle 占用的 Alt+Space
        let err = reg
            .bind(
                &actions,
                "clipboard.open",
                HotkeySpec::parse("Alt+Space").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, HotkeyConflictKind::InternalAction { .. }));

        // ② 系统保留键：Alt+F4
        let err = reg
            .bind(
                &actions,
                "clipboard.open",
                HotkeySpec::parse("Alt+F4").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, HotkeyConflictKind::SystemReserved(_)));

        // ④ Windows Mac 键位层冲突：Alt+C
        let err = reg
            .bind(
                &actions,
                "clipboard.open",
                HotkeySpec::parse("Alt+C").unwrap(),
            )
            .unwrap_err();
        assert!(matches!(err, HotkeyConflictKind::MacKeymapCollision(_)));

        // ③ 外部应用占用标记（如 Flow Launcher 占用 Alt+Space）
        reg.mark_external_conflict(ACTION_LAUNCHER_TOGGLE, "Flow Launcher");
        assert!(reg.has_any_conflict());
        assert!(matches!(
            reg.get(ACTION_LAUNCHER_TOGGLE).unwrap().state,
            HotkeyRegistrationState::Conflict(HotkeyConflictKind::ExternalOccupied(_))
        ));

        // 模块禁用挂起热键但保留配置，恢复后重新注册
        reg.suspend_module(&actions, "builtin.clipboard");
        let suspended = reg.get("clipboard.open").unwrap();
        assert_eq!(
            suspended.state,
            HotkeyRegistrationState::SuspendedByModuleDisabled
        );
        assert_eq!(
            suspended.binding.as_ref().map(HotkeySpec::canonical).as_deref(),
            Some("Ctrl+Shift+V")
        );

        reg.resume_module(&actions, "builtin.clipboard");
        assert_eq!(
            reg.get("clipboard.open").unwrap().state,
            HotkeyRegistrationState::Registered
        );
    }

    #[test]
    fn config_service_four_layers_and_cross_device_rebind_detection() {
        let base = std::env::temp_dir().join(format!("nookim-cfg-test-{}", std::process::id()));
        let dir_win = base.join("win");
        let dir_mac = base.join("mac");
        let _ = std::fs::remove_dir_all(&base);

        let mut win_cfg = ConfigService::load_or_create(&dir_win, "Windows").unwrap();
        win_cfg.shared.workspaces.push(LogicalWorkspace {
            id: "ws.nookim".into(),
            label: "Nookim".into(),
            alias: Some("nk".into()),
        });
        win_cfg
            .device
            .workspace_paths
            .insert("ws.nookim".into(), r"D:\project\nookim".into());
        win_cfg.platform.windows_mac_keymap_enabled = true;
        win_cfg.save_all().unwrap();

        let bundle = win_cfg.export_bundle();

        // 模拟导入到 macOS 设备：Shared 导入，Windows Platform 不覆盖 macOS Platform，Device 路径需重绑
        let mut mac_cfg = ConfigService::load_or_create(&dir_mac, "macOS").unwrap();
        let report = mac_cfg.import_bundle(bundle).unwrap();
        assert_eq!(report.missing_workspace_bindings, vec!["ws.nookim"]);
        assert!(!mac_cfg.platform.windows_mac_keymap_enabled);
        assert_eq!(mac_cfg.shared.workspaces.len(), 1);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn shared_config_lexicon_provider_migration_and_schema_are_valid() {
        let schema: serde_json::Value =
            serde_json::from_str(SHARED_CONFIG_SCHEMA_JSON).expect("valid shared config schema");
        let props = schema["properties"].as_object().expect("schema properties");
        assert!(props.contains_key("lexicon_provider"));
        assert!(props.contains_key("lexicon_base_url"));
        assert!(props.contains_key("lexicon_model"));
        assert!(props.contains_key("lexicon_provider_models"));
        assert!(!props.contains_key("lexicon_gemini_model"));

        let legacy_json = serde_json::json!({
            "schema_version": 1,
            "blur_to_hide": true,
            "lexicon_gemini_model": "  gemini-3.8-flash  ",
            "workspaces": [],
            "quicklinks": [],
            "favorites": []
        })
        .to_string();
        let mut cfg: SharedConfig = serde_json::from_str(&legacy_json).unwrap();
        assert_eq!(cfg.lexicon_model, "  gemini-3.8-flash  ");
        cfg.normalize_appearance();
        assert_eq!(cfg.lexicon_provider, "gemini");
        assert_eq!(cfg.lexicon_model, "gemini-3.8-flash");
        let migrated = cfg
            .lexicon_provider_models
            .get("gemini")
            .expect("migrated gemini provider models");
        assert_eq!(migrated.default_model, "gemini-3.8-flash");
        assert_eq!(migrated.catalog_models, vec!["gemini-3.8-flash"]);
        assert_eq!(migrated.enabled_models, vec!["gemini-3.8-flash"]);

        for modern_model in [
            "gemini-3.5-flash-lite",
            "gemini-4-hydrogen",
            "gemini-4-neon",
        ] {
            cfg.lexicon_provider = "  GEMINI ".into();
            cfg.lexicon_model = modern_model.into();
            cfg.lexicon_provider_models.clear();
            cfg.normalize_appearance();
            assert_eq!(cfg.lexicon_provider, "gemini");
            assert_eq!(cfg.lexicon_model, modern_model);
            let entry = cfg.lexicon_provider_models.get("gemini").unwrap();
            assert_eq!(entry.default_model, modern_model);
            assert_eq!(entry.catalog_models, vec![modern_model]);
            assert_eq!(entry.enabled_models, vec![modern_model]);
        }

        cfg.lexicon_provider = "unknown-vendor".into();
        cfg.lexicon_model = "gemini-4-argon".into();
        cfg.lexicon_provider_models.clear();
        cfg.lexicon_provider_models.insert(
            "  GEMINI ".into(),
            LexiconProviderModelsConfig {
                default_model: "  gemini-4-hydrogen ".into(),
                enabled_models: vec![
                    " gemini-4-hydrogen ".into(),
                    "".into(),
                    "gemini-4-neon".into(),
                    "gemini-4-hydrogen".into(),
                ],
                catalog_models: vec![
                    "gemini-4-hydrogen".into(),
                    " ".into(),
                    "gemini-4-neon".into(),
                    "gemini-4-neon".into(),
                ],
            },
        );
        cfg.normalize_appearance();
        assert_eq!(cfg.lexicon_provider, "gemini");
        let existing = cfg.lexicon_provider_models.get("gemini").unwrap();
        assert_eq!(existing.default_model, "gemini-4-hydrogen");
        assert_eq!(
            existing.enabled_models,
            vec!["gemini-4-hydrogen", "gemini-4-neon"]
        );
        assert_eq!(
            existing.catalog_models,
            vec!["gemini-4-hydrogen", "gemini-4-neon"]
        );

        cfg.lexicon_provider = "DeepSeek".into();
        cfg.lexicon_model = "deepseek-reasoner".into();
        cfg.normalize_appearance();
        assert_eq!(cfg.lexicon_provider, "deepseek");
        assert_eq!(cfg.lexicon_model, "deepseek-reasoner");
        let ds = cfg.lexicon_provider_models.get("deepseek").unwrap();
        assert_eq!(ds.default_model, "deepseek-reasoner");
        assert_eq!(ds.catalog_models, vec!["deepseek-reasoner"]);
        assert_eq!(ds.enabled_models, vec!["deepseek-reasoner"]);
    }
}
