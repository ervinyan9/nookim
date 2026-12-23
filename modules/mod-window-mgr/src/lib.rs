pub mod layout;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use nookim_platform::{
    FrontmostWindowSnapshot, MonitorInfo, PlatformError, PlatformResult, WindowRect,
    get_window_rect, list_work_monitors, set_window_rect,
};
use nookim_sdk::{
    Action, ActionOutcome, Capability, McpExposurePolicy, ModuleContext, ModuleManifest,
    ModuleResult, NookimModule, Payload, PermissionKind, QueryContext, QueryHit, RowSignal,
    SupportedOs,
};

pub use layout::{
    ACTION_WINDOW_BOTTOM_HALF, ACTION_WINDOW_BOTTOM_LEFT, ACTION_WINDOW_BOTTOM_RIGHT,
    ACTION_WINDOW_CENTER, ACTION_WINDOW_CENTER_THIRD, ACTION_WINDOW_FIRST_THIRD,
    ACTION_WINDOW_LAST_THIRD, ACTION_WINDOW_LEFT_HALF, ACTION_WINDOW_MAXIMIZE,
    ACTION_WINDOW_NEXT_DISPLAY, ACTION_WINDOW_PREV_DISPLAY, ACTION_WINDOW_RESTORE,
    ACTION_WINDOW_RIGHT_HALF, ACTION_WINDOW_TOP_HALF, ACTION_WINDOW_TOP_LEFT,
    ACTION_WINDOW_TOP_RIGHT, WindowSnapAction, compute_target_rect, find_monitor_index_for_rect,
};

pub const WINDOW_MGR_MODULE_ID: &str = "builtin.window_mgr";

const MANIFEST: ModuleManifest = ModuleManifest {
    id: WINDOW_MGR_MODULE_ID,
    name: "窗口分屏",
    icon: "grid",
    triggers: &[
        "win",
        "window",
        "分屏",
        "窗口",
        "左半屏",
        "右半屏",
        "上半屏",
        "下半屏",
        "三分",
        "左上",
        "右上",
        "左下",
        "右下",
        "最大化",
        "居中",
        "下一显示器",
        "上一显示器",
        "还原",
        "left",
        "right",
        "top",
        "bottom",
        "third",
        "quarter",
        "max",
        "center",
        "next",
        "prev",
        "restore",
    ],
    capabilities: &[Capability::ManageWindow],
    required_permissions: &[PermissionKind::Accessibility],
    supported_os: SupportedOs::All,
    default_enabled: true,
    core_locked: false,
    mcp_policy: McpExposurePolicy::Disabled,
};

#[derive(Clone, Default)]
pub struct WindowMgrHandle {
    saved_rects: Arc<Mutex<HashMap<u64, WindowRect>>>,
}

impl WindowMgrHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn target_key(target: &FrontmostWindowSnapshot) -> Option<u64> {
        target
            .window_id
            .filter(|&id| id != 0)
            .or_else(|| target.pid.map(|p| (1u64 << 63) | p as u64))
    }

    pub fn execute_snap(
        &self,
        action: WindowSnapAction,
        target: &FrontmostWindowSnapshot,
        gap_px: u32,
    ) -> Result<String, String> {
        self.execute_snap_with(
            action,
            target,
            gap_px,
            list_work_monitors,
            get_window_rect,
            set_window_rect,
        )
    }

    fn execute_snap_with<FM, FG, FS>(
        &self,
        action: WindowSnapAction,
        target: &FrontmostWindowSnapshot,
        gap_px: u32,
        list_monitors: FM,
        get_rect: FG,
        set_rect: FS,
    ) -> Result<String, String>
    where
        FM: FnOnce() -> Vec<MonitorInfo>,
        FG: FnOnce(&FrontmostWindowSnapshot) -> PlatformResult<WindowRect>,
        FS: FnOnce(&FrontmostWindowSnapshot, WindowRect) -> PlatformResult<()>,
    {
        let key = Self::target_key(target);
        let label = display_target_name(target);

        if action == WindowSnapAction::Restore {
            let key = key.ok_or_else(|| "未识别到可还原的目标窗口".to_string())?;
            let saved = {
                let mut map = self
                    .saved_rects
                    .lock()
                    .map_err(|_| "窗口状态锁异常".to_string())?;
                map.remove(&key)
            }
            .ok_or_else(|| format!("没有「{label}」已保存的原位置记录"))?;

            if let Err(err) = set_rect(target, saved) {
                if let Ok(mut map) = self.saved_rects.lock() {
                    map.entry(key).or_insert(saved);
                }
                return Err(format_platform_error(err));
            }
            return Ok(format!("已还原「{label}」原位置"));
        }

        let monitors = list_monitors();
        let current = get_rect(target).map_err(format_platform_error)?;
        let target_rect =
            compute_target_rect(action, current, &monitors, gap_px).ok_or_else(|| match action {
                WindowSnapAction::NextDisplay | WindowSnapAction::PrevDisplay => {
                    "当前仅检测到单个显示器，无法跨屏移动".to_string()
                }
                _ => "未检测到可用显示器工作区".to_string(),
            })?;

        set_rect(target, target_rect).map_err(format_platform_error)?;

        if let Some(key) = key
            && let Ok(mut map) = self.saved_rects.lock()
        {
            map.entry(key).or_insert(current);
        }

        Ok(format!("已调整「{label}」：{}", action.title()))
    }
}

fn display_target_name(target: &FrontmostWindowSnapshot) -> &str {
    let name = target.app_name.trim();
    if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
        "窗口"
    } else {
        name
    }
}

fn format_platform_error(err: PlatformError) -> String {
    match err {
        PlatformError::PermissionDenied(detail) => {
            if detail.trim().is_empty() {
                "缺少窗口控制权限，请在系统设置中授予「辅助功能」权限".into()
            } else {
                format!("缺少窗口控制权限，请在系统设置中授予「辅助功能」权限（{detail}）")
            }
        }
        PlatformError::Unsupported(detail) => format!("当前平台暂不支持窗口分屏：{detail}"),
        PlatformError::System(detail) => format!("窗口操作失败：{detail}"),
    }
}

pub struct WindowMgrModule {
    handle: WindowMgrHandle,
}

impl Default for WindowMgrModule {
    fn default() -> Self {
        Self::new(WindowMgrHandle::new())
    }
}

impl WindowMgrModule {
    pub fn new(handle: WindowMgrHandle) -> Self {
        Self { handle }
    }

    pub fn handle(&self) -> &WindowMgrHandle {
        &self.handle
    }
}

impl NookimModule for WindowMgrModule {
    fn manifest(&self) -> &ModuleManifest {
        &MANIFEST
    }

    fn query(&self, input: &QueryContext) -> Vec<QueryHit> {
        let q = input.raw_input.trim().to_ascii_lowercase();
        if q.is_empty() {
            return Vec::new();
        }

        let show_all = matches!(q.as_str(), "win" | "window" | "分屏" | "窗口" | "snap");
        let mut hits = Vec::new();

        for (idx, action) in WindowSnapAction::ALL.into_iter().enumerate() {
            let Some(score) = match_action_score(&q, action, show_all, idx) else {
                continue;
            };
            hits.push(QueryHit {
                module_id: WINDOW_MGR_MODULE_ID.into(),
                id: action.action_id().into(),
                icon: "grid".into(),
                icon_image: None,
                title: action.title().into(),
                meta: Some("窗口分屏 · 作用于唤出前窗口".into()),
                inline_answer: None,
                score,
                signal: RowSignal::None,
                primary_action: Action {
                    id: action.action_id().into(),
                    label: action.title().into(),
                    icon: "grid".into(),
                    shortcut: Some(action.default_shortcut().into()),
                    requires_confirmation: false,
                },
                secondary_actions: Vec::new(),
            });
        }

        hits.sort_by(|a, b| b.score.cmp(&a.score));
        hits
    }

    fn execute(
        &self,
        action_id: &str,
        _payload: Payload,
        _ctx: &ModuleContext,
    ) -> ModuleResult<ActionOutcome> {
        let Some(action) = WindowSnapAction::from_action_id(action_id) else {
            return Ok(ActionOutcome::Done);
        };
        Ok(ActionOutcome::StatusHint(format!(
            "请在目标窗口前置时执行「{}」（{}）",
            action.title(),
            action.default_shortcut()
        )))
    }
}

fn match_action_score(
    q: &str,
    action: WindowSnapAction,
    show_all: bool,
    order_idx: usize,
) -> Option<u32> {
    let order_bonus = 16u32.saturating_sub(order_idx as u32);
    if show_all {
        return Some(760 + order_bonus);
    }

    let title_lower = action.title().to_ascii_lowercase();
    let id_lower = action.action_id().to_ascii_lowercase();

    if title_lower == q || id_lower == q {
        return Some(960);
    }
    for kw in action.keywords() {
        let kw_lower = kw.to_ascii_lowercase();
        if kw_lower == q {
            return Some(930 + order_bonus);
        }
    }

    if title_lower.contains(q) || id_lower.contains(q) {
        return Some(860 + order_bonus);
    }
    for kw in action.keywords() {
        let kw_lower = kw.to_ascii_lowercase();
        if kw_lower.starts_with(q) {
            return Some(830 + order_bonus);
        }
        if q.len() >= 2 && kw_lower.contains(q) {
            return Some(790 + order_bonus);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use nookim_sdk::TargetPrivilege;

    use super::*;

    fn target(app: &str, pid: Option<u32>, window_id: Option<u64>) -> FrontmostWindowSnapshot {
        FrontmostWindowSnapshot {
            app_name: app.into(),
            pid,
            window_id,
            privilege: TargetPrivilege::Standard,
        }
    }

    fn single_monitor() -> Vec<MonitorInfo> {
        vec![MonitorInfo {
            name: "Main".into(),
            is_primary: true,
            work_x: 0,
            work_y: 0,
            work_width: 1920,
            work_height: 1080,
            scale_factor: 1.0,
        }]
    }

    #[test]
    fn target_key_prefers_nonzero_window_id_then_pid() {
        assert_eq!(WindowMgrHandle::target_key(&target("A", Some(42), Some(99))), Some(99));
        assert_eq!(
            WindowMgrHandle::target_key(&target("A", Some(42), Some(0))),
            Some((1u64 << 63) | 42)
        );
        assert_eq!(
            WindowMgrHandle::target_key(&target("A", Some(42), None)),
            Some((1u64 << 63) | 42)
        );
        assert_eq!(WindowMgrHandle::target_key(&target("A", None, None)), None);
    }

    #[test]
    fn handle_saves_original_once_and_restores() {
        let handle = WindowMgrHandle::new();
        let win = target("Finder", Some(10), Some(101));
        let original = WindowRect {
            x: 120,
            y: 80,
            width: 900,
            height: 600,
        };
        let state = RefCell::new(original);

        let msg1 = handle
            .execute_snap_with(
                WindowSnapAction::LeftHalf,
                &win,
                0,
                single_monitor,
                |_| Ok(*state.borrow()),
                |_, r| {
                    *state.borrow_mut() = r;
                    Ok(())
                },
            )
            .unwrap();
        assert!(msg1.contains("窗口左半屏"));
        assert_eq!(
            *state.borrow(),
            WindowRect {
                x: 0,
                y: 0,
                width: 960,
                height: 1080
            }
        );

        handle
            .execute_snap_with(
                WindowSnapAction::RightHalf,
                &win,
                0,
                single_monitor,
                |_| Ok(*state.borrow()),
                |_, r| {
                    *state.borrow_mut() = r;
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(
            *state.borrow(),
            WindowRect {
                x: 960,
                y: 0,
                width: 960,
                height: 1080
            }
        );

        let restore_msg = handle
            .execute_snap_with(
                WindowSnapAction::Restore,
                &win,
                0,
                single_monitor,
                |_| Ok(*state.borrow()),
                |_, r| {
                    *state.borrow_mut() = r;
                    Ok(())
                },
            )
            .unwrap();
        assert!(restore_msg.contains("已还原"));
        assert_eq!(*state.borrow(), original);

        let second_restore = handle.execute_snap_with(
            WindowSnapAction::Restore,
            &win,
            0,
            single_monitor,
            |_| Ok(*state.borrow()),
            |_, _| Ok(()),
        );
        assert!(second_restore.is_err());
    }

    #[test]
    fn handle_keeps_saved_rect_if_restore_fails_and_surfaces_permission_error() {
        let handle = WindowMgrHandle::new();
        let win = target("Terminal", Some(20), Some(202));
        let original = WindowRect {
            x: 50,
            y: 50,
            width: 800,
            height: 500,
        };

        handle
            .execute_snap_with(
                WindowSnapAction::Maximize,
                &win,
                0,
                single_monitor,
                |_| Ok(original),
                |_, _| Ok(()),
            )
            .unwrap();

        let err = handle
            .execute_snap_with(
                WindowSnapAction::Restore,
                &win,
                0,
                single_monitor,
                |_| Ok(original),
                |_, _| Err(PlatformError::PermissionDenied("AX not trusted".into())),
            )
            .unwrap_err();
        assert!(err.contains("辅助功能"));

        let mut restored = None;
        handle
            .execute_snap_with(
                WindowSnapAction::Restore,
                &win,
                0,
                single_monitor,
                |_| Ok(original),
                |_, r| {
                    restored = Some(r);
                    Ok(())
                },
            )
            .unwrap();
        assert_eq!(restored, Some(original));
    }

    #[test]
    fn handle_does_not_save_when_set_rect_fails_or_single_display_move() {
        let handle = WindowMgrHandle::new();
        let win = target("Notes", Some(30), Some(303));
        let original = WindowRect {
            x: 100,
            y: 100,
            width: 600,
            height: 400,
        };

        let single_err = handle
            .execute_snap_with(
                WindowSnapAction::NextDisplay,
                &win,
                0,
                single_monitor,
                |_| Ok(original),
                |_, _| Ok(()),
            )
            .unwrap_err();
        assert!(single_err.contains("单个显示器"));

        let perm_err = handle
            .execute_snap_with(
                WindowSnapAction::Center,
                &win,
                0,
                single_monitor,
                |_| Err(PlatformError::PermissionDenied(String::new())),
                |_, _| Ok(()),
            )
            .unwrap_err();
        assert!(perm_err.contains("辅助功能"));

        let restore_err = handle.execute_snap_with(
            WindowSnapAction::Restore,
            &win,
            0,
            single_monitor,
            |_| Ok(original),
            |_, _| Ok(()),
        );
        assert!(restore_err.is_err());
    }

    #[test]
    fn module_manifest_and_query_matching() {
        let module = WindowMgrModule::default();
        let manifest = module.manifest();
        assert_eq!(manifest.id, "builtin.window_mgr");
        assert_eq!(manifest.name, "窗口分屏");
        assert!(manifest.default_enabled);
        assert!(!manifest.core_locked);
        assert!(matches!(manifest.supported_os, SupportedOs::All));

        let q = |raw: &str| {
            module.query(&QueryContext {
                raw_input: raw.into(),
                clipboard: None,
            })
        };

        assert_eq!(q("").len(), 0);
        assert_eq!(q("win").len(), 16);
        assert_eq!(q("分屏").len(), 16);
        assert_eq!(q("窗口").len(), 16);

        let left_hits = q("左半屏");
        assert!(left_hits.iter().any(|h| h.primary_action.id == ACTION_WINDOW_LEFT_HALF));
        assert!(left_hits.iter().all(|h| h.module_id == "builtin.window_mgr"));

        let third_hits = q("third");
        assert_eq!(third_hits.len(), 3);

        let quarter_hits = q("quarter");
        assert_eq!(quarter_hits.len(), 4);

        let restore_hits = q("restore");
        assert_eq!(restore_hits.len(), 1);
        assert_eq!(restore_hits[0].primary_action.id, ACTION_WINDOW_RESTORE);
    }

    #[test]
    fn module_execute_returns_status_hint_for_known_action() {
        let module = WindowMgrModule::default();
        let ctx = ModuleContext {
            module_id: WINDOW_MGR_MODULE_ID.into(),
            data_dir: std::env::temp_dir(),
            permissions: nookim_sdk::PermissionReport {
                items: Vec::new(),
                secure_input_active: false,
                secure_input_pid: None,
                frontmost_privilege: TargetPrivilege::Standard,
            },
        };
        let out = module
            .execute(ACTION_WINDOW_LEFT_HALF, Payload::Empty, &ctx)
            .unwrap();
        assert!(matches!(out, ActionOutcome::StatusHint(s) if s.contains("窗口左半屏")));

        let unknown = module
            .execute("window.does_not_exist", Payload::Empty, &ctx)
            .unwrap();
        assert!(matches!(unknown, ActionOutcome::Done));
    }
}
