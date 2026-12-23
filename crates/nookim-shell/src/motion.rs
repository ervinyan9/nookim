use std::time::Duration;

use gpui::{Animation, SpringAnimation, SpringConfig, ease_out_quint};

/// 桌角（Nookim）统一动效设计系统（单一真相源，对齐 theme.rs 与 assets.rs）。
/// 后续所有面板、抽屉、弹层、子视图与钉图统一复用此处的时长、缓动曲线与临界阻尼弹簧参数，
/// 确保整套软件拥有一致的“冷冽金属阻尼”物理手感，拒绝生硬跳变或廉价回弹。
pub struct NookimMotion;

impl NookimMotion {
    /// 极速退场与微型弹层（如隐藏淡出、Ctrl+K 动作菜单）
    pub const FAST: Duration = Duration::from_millis(110);
    /// 标准入场与视图切换（如主面板唤出、设置分区切换）
    pub const NORMAL: Duration = Duration::from_millis(150);
    /// 收起后等待弹簧落稳再回收透明窗口高度的缓冲时长
    pub const COLLAPSE_SETTLE_DELAY: Duration = Duration::from_millis(210);

    /// 临界阻尼弹簧参数（stiffness=520, damping=44, mass=1.0）：
    /// 响应极快、收敛干脆、几乎无过冲回弹，且支持中途打断无缝反向。
    pub fn panel_spring() -> SpringConfig {
        SpringConfig::new(520.0, 44.0, 1.0)
    }

    pub fn height_spring(target_px: f32) -> SpringAnimation<gpui::Pixels> {
        SpringAnimation::new(Self::panel_spring())
            .to(gpui::px(target_px))
            .with_epsilon(0.5)
    }

    pub fn enter_animation() -> Animation {
        Animation::new(Self::NORMAL).with_easing(ease_out_quint())
    }

    pub fn exit_animation() -> Animation {
        Animation::new(Self::FAST).with_easing(ease_out_quint())
    }

    pub fn popover_animation() -> Animation {
        Animation::new(Self::FAST).with_easing(ease_out_quint())
    }

    pub fn stage_fade_animation() -> Animation {
        Animation::new(Self::NORMAL).with_easing(ease_out_quint())
    }

    pub fn tab_transition_animation() -> Animation {
        Animation::new(Duration::from_millis(130)).with_easing(ease_out_quint())
    }
}
