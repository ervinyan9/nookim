use serde::{Deserialize, Serialize};

pub type ModuleId = &'static str;

/// 跨模块能力意图枚举：模块之间严禁直接依赖，只能通过内核按 Capability 路由。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    LaunchApp,
    OpenUrl,
    RunCommand,
    Translate,
    Ocr,
    CaptureScreen,
    PickColor,
    ManageWindow,
    StashFile,
    DropTransfer,
    InspectPorts,
    QuickAi,
}

/// 模块运行所需的系统级权限声明。模块未启用前，内核绝不提前向 OS 申请对应权限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionKind {
    /// macOS Accessibility（窗口分屏 + Auto-Paste 按键模拟）
    Accessibility,
    /// macOS Screen Recording（截屏 + 取色）
    ScreenRecording,
    /// macOS Local Network / Windows Firewall UDP（iroh 局域网与 P2P 发现）
    LocalNetwork,
}

/// 外部 MCP 暴露策略：模块启用 ≠ MCP 暴露，默认永久关闭。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum McpExposurePolicy {
    /// 不向外部 MCP 暴露（默认）
    Disabled,
    /// 只读无隐私风险工具（允许在用户显式开启后自动调用）
    ReadSafe,
    /// 涉及隐私读取（剪贴板/草稿/截图），调用时必须弹桌角物理按键确认
    PrivacySensitive,
    /// 破坏性/系统变更操作（杀进程/停服务/运行命令），调用时必须物理确认且默认禁止外部调用
    MutatingDangerous,
}

/// 模块支持的操作系统范围：平台独有模块（如 Windows Mac 键位层）在非目标系统自动隐藏且不启停。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum SupportedOs {
    #[default]
    All,
    WindowsOnly,
    MacOsOnly,
}

impl SupportedOs {
    pub fn matches_current_os(self) -> bool {
        match self {
            Self::All => true,
            Self::WindowsOnly => cfg!(target_os = "windows"),
            Self::MacOsOnly => cfg!(target_os = "macos"),
        }
    }

    pub fn matches_os(self, os_name: &str) -> bool {
        match self {
            Self::All => true,
            Self::WindowsOnly => os_name.eq_ignore_ascii_case("windows"),
            Self::MacOsOnly => os_name.eq_ignore_ascii_case("macos"),
        }
    }
}

/// 模块静态清单：无论模块是否启用，内核启动时均可零开销读取。
#[derive(Debug, Clone)]
pub struct ModuleManifest {
    pub id: ModuleId,
    pub name: &'static str,
    pub icon: &'static str,
    pub triggers: &'static [&'static str],
    pub capabilities: &'static [Capability],
    pub required_permissions: &'static [PermissionKind],
    pub supported_os: SupportedOs,
    pub default_enabled: bool,
    /// 仅核心底座不可关闭，其余所有功能模块均可动态开关。
    pub core_locked: bool,
    pub mcp_policy: McpExposurePolicy,
}
