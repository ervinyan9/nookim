use serde::{Deserialize, Serialize};

use crate::manifest::PermissionKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PermissionState {
    Granted,
    Denied,
    /// 签名变更导致系统设置看似开启、实则失效（macOS 常见 TCC 陈旧态）
    StaleSignature,
    NotRequired,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionItem {
    pub kind: PermissionKind,
    pub state: PermissionState,
    pub settings_uri: Option<String>,
}

/// 目标前台窗口的特权级别（用于 Windows UIPI 优雅降级判断）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TargetPrivilege {
    Standard,
    Elevated,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionReport {
    pub items: Vec<PermissionItem>,
    /// macOS 安全键盘输入（SecureEventInput）是否正被某个进程占用
    pub secure_input_active: bool,
    pub secure_input_pid: Option<u32>,
    pub frontmost_privilege: TargetPrivilege,
}

impl PermissionReport {
    pub fn state_of(&self, kind: PermissionKind) -> PermissionState {
        self.items
            .iter()
            .find(|item| item.kind == kind)
            .map(|item| item.state)
            .unwrap_or(PermissionState::Unknown)
    }
}
