use gpui::{Rgba, rgba};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    SmokedTitanium,
    AnodizedSilver,
}

/// 严格对应 design/prototype.html 与 docs/design-system.md 的唯一色彩语义 Token 源。
#[derive(Debug, Clone, Copy)]
pub struct NookimTheme {
    pub mode: ThemeMode,
    pub window_bg: Rgba,
    pub elevated_bg: Rgba,
    pub footer_bg: Rgba,
    pub selected_bg: Rgba,
    pub keycap_bg: Rgba,
    pub keycap_border: Rgba,
    pub window_border: Rgba,
    pub specular_top: Rgba,
    pub selected_border: Rgba,
    pub hairline: Rgba,
    pub text_primary: Rgba,
    pub text_muted: Rgba,
    pub accent_metallic: Rgba,
    pub switch_on_bg: Rgba,
    pub switch_off_bg: Rgba,
    pub switch_knob: Rgba,
    pub signal_ok: Rgba,
    pub signal_err: Rgba,
}

impl NookimTheme {
    pub fn smoked_titanium() -> Self {
        Self {
            mode: ThemeMode::SmokedTitanium,
            // 纯净烟熏钛灰实底（100% 不透明，杜绝无毛玻璃时背后窗口文字与色块透出）
            window_bg: rgba(0x21252bff),
            elevated_bg: rgba(0x181b20ff),
            footer_bg: rgba(0x1a1d23ff),
            selected_bg: rgba(0xebf0f814),
            keycap_bg: rgba(0x2d323bff),
            keycap_border: rgba(0xebf0f81c),
            window_border: rgba(0xe2e8f014),
            specular_top: rgba(0x00000000),
            selected_border: rgba(0xebf0f814),
            hairline: rgba(0xe2e8f012),
            text_primary: rgba(0xf4f6f9ff),
            text_muted: rgba(0x9aa4b2ff),
            accent_metallic: rgba(0xe2e8f0ff),
            switch_on_bg: rgba(0xcbd5e1ff),
            switch_off_bg: rgba(0x3a404aff),
            switch_knob: rgba(0x181b20ff),
            signal_ok: rgba(0x6ee7b7ff),
            signal_err: rgba(0xfca5a5ff),
        }
    }

    pub fn anodized_silver() -> Self {
        Self {
            mode: ThemeMode::AnodizedSilver,
            window_bg: rgba(0xedf0f4ff),
            elevated_bg: rgba(0xffffffff),
            footer_bg: rgba(0xe2e7eeff),
            selected_bg: rgba(0xffffffcc),
            keycap_bg: rgba(0xf8fafcff),
            keycap_border: rgba(0x1e293b1a),
            window_border: rgba(0x1e293b1a),
            specular_top: rgba(0x00000000),
            selected_border: rgba(0x1e293b14),
            hairline: rgba(0x1e293b12),
            text_primary: rgba(0x171b21ff),
            text_muted: rgba(0x556070ff),
            accent_metallic: rgba(0x1e2530ff),
            switch_on_bg: rgba(0x334155ff),
            switch_off_bg: rgba(0xcbd5e1ff),
            switch_knob: rgba(0xffffffff),
            signal_ok: rgba(0x15803dff),
            signal_err: rgba(0xb91c1cff),
        }
    }

    pub fn toggle(self) -> Self {
        match self.mode {
            ThemeMode::SmokedTitanium => Self::anodized_silver(),
            ThemeMode::AnodizedSilver => Self::smoked_titanium(),
        }
    }
}
