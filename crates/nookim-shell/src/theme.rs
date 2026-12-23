use std::fs;
use std::path::Path;

use gpui::{Rgba, rgba};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    SmokedTitanium,
    AnodizedSilver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    System,
    Dark,
    Light,
}

impl AppearanceMode {
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dark" => Self::Dark,
            "light" => Self::Light,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

/// 唯一色彩语义 Token 源：支持内置预设与 `~/.nookim/themes/*.json` 外部扩展主题。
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

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ThemeColorsSpec {
    pub window_bg: Option<String>,
    pub elevated_bg: Option<String>,
    pub footer_bg: Option<String>,
    pub selected_bg: Option<String>,
    pub keycap_bg: Option<String>,
    pub keycap_border: Option<String>,
    pub window_border: Option<String>,
    pub specular_top: Option<String>,
    pub selected_border: Option<String>,
    pub hairline: Option<String>,
    pub text_primary: Option<String>,
    pub text_muted: Option<String>,
    pub accent_metallic: Option<String>,
    pub switch_on_bg: Option<String>,
    pub switch_off_bg: Option<String>,
    pub switch_knob: Option<String>,
    pub signal_ok: Option<String>,
    pub signal_err: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeDefinition {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// `"dark"` | `"light"`
    pub base: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub icon_pack: Option<String>,
    #[serde(default)]
    pub colors: ThemeColorsSpec,
}

#[derive(Debug, Clone)]
pub struct ThemeEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub is_dark: bool,
    pub is_custom: bool,
    pub icon_pack: Option<String>,
    pub palette: NookimTheme,
}

#[derive(Debug, Clone)]
pub struct ThemeRegistry {
    entries: Vec<ThemeEntry>,
}

impl ThemeRegistry {
    pub fn load(config_dir: &Path) -> Self {
        let mut entries = vec![
            ThemeEntry {
                id: "smoked_titanium".into(),
                name: "烟熏钛灰".into(),
                description: "冷钛金属暗调".into(),
                is_dark: true,
                is_custom: false,
                icon_pack: None,
                palette: NookimTheme::smoked_titanium(),
            },
            ThemeEntry {
                id: "obsidian_ink".into(),
                name: "曜石墨黑".into(),
                description: "高对比深邃炭黑".into(),
                is_dark: true,
                is_custom: false,
                icon_pack: None,
                palette: NookimTheme::obsidian_ink(),
            },
            ThemeEntry {
                id: "anodized_silver".into(),
                name: "阳极亮银".into(),
                description: "冷铝质感亮调".into(),
                is_dark: false,
                is_custom: false,
                icon_pack: None,
                palette: NookimTheme::anodized_silver(),
            },
            ThemeEntry {
                id: "warm_paper".into(),
                name: "暖纸米白".into(),
                description: "柔和暖白低眩光".into(),
                is_dark: false,
                is_custom: false,
                icon_pack: None,
                palette: NookimTheme::warm_paper(),
            },
        ];

        let themes_dir = config_dir.join("themes");
        if let Ok(read_dir) = fs::read_dir(&themes_dir) {
            let mut paths: Vec<_> = read_dir
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("json"))
                .collect();
            paths.sort();

            for path in paths {
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                let Ok(def) = serde_json::from_str::<ThemeDefinition>(&raw) else {
                    continue;
                };
                let id = def.id.trim().to_string();
                let name = def.name.trim().to_string();
                if id.is_empty() || name.is_empty() {
                    continue;
                }
                let is_dark = !def.base.eq_ignore_ascii_case("light");
                let base_palette = if is_dark {
                    NookimTheme::smoked_titanium()
                } else {
                    NookimTheme::anodized_silver()
                };
                let palette = base_palette.apply_overrides(&def.colors);
                let entry = ThemeEntry {
                    id: id.clone(),
                    name,
                    description: if def.description.trim().is_empty() {
                        "自定义主题".into()
                    } else {
                        def.description.trim().to_string()
                    },
                    is_dark,
                    is_custom: true,
                    icon_pack: def
                        .icon_pack
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                    palette,
                };
                if let Some(existing) = entries.iter_mut().find(|e| e.id == id) {
                    *existing = entry;
                } else {
                    entries.push(entry);
                }
            }
        }

        Self { entries }
    }

    pub fn entries(&self) -> &[ThemeEntry] {
        &self.entries
    }

    pub fn dark_entries(&self) -> Vec<&ThemeEntry> {
        self.entries.iter().filter(|e| e.is_dark).collect()
    }

    pub fn light_entries(&self) -> Vec<&ThemeEntry> {
        self.entries.iter().filter(|e| !e.is_dark).collect()
    }

    pub fn find(&self, id: &str) -> Option<&ThemeEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn resolve(
        &self,
        mode: AppearanceMode,
        system_is_dark: bool,
        dark_id: &str,
        light_id: &str,
    ) -> &ThemeEntry {
        let want_dark = match mode {
            AppearanceMode::System => system_is_dark,
            AppearanceMode::Dark => true,
            AppearanceMode::Light => false,
        };
        if want_dark {
            self.find(dark_id)
                .filter(|e| e.is_dark)
                .or_else(|| self.find("smoked_titanium"))
                .unwrap_or(&self.entries[0])
        } else {
            self.find(light_id)
                .filter(|e| !e.is_dark)
                .or_else(|| self.find("anodized_silver"))
                .unwrap_or(&self.entries[0])
        }
    }
}

pub fn parse_hex_rgba(raw: &str) -> Option<Rgba> {
    let hex = raw.trim().strip_prefix('#').unwrap_or(raw.trim());
    let val = match hex.len() {
        6 => {
            let rgb = u32::from_str_radix(hex, 16).ok()?;
            (rgb << 8) | 0xff
        }
        8 => u32::from_str_radix(hex, 16).ok()?,
        _ => return None,
    };
    Some(rgba(val))
}

impl NookimTheme {
    pub fn smoked_titanium() -> Self {
        Self {
            mode: ThemeMode::SmokedTitanium,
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

    pub fn obsidian_ink() -> Self {
        Self {
            mode: ThemeMode::SmokedTitanium,
            window_bg: rgba(0x131519ff),
            elevated_bg: rgba(0x1c1f26ff),
            footer_bg: rgba(0x0f1115ff),
            selected_bg: rgba(0xffffff18),
            keycap_bg: rgba(0x252932ff),
            keycap_border: rgba(0xffffff1f),
            window_border: rgba(0xffffff18),
            specular_top: rgba(0x00000000),
            selected_border: rgba(0xffffff26),
            hairline: rgba(0xffffff14),
            text_primary: rgba(0xf8fafcff),
            text_muted: rgba(0x8c96a6ff),
            accent_metallic: rgba(0xf1f5f9ff),
            switch_on_bg: rgba(0xe2e8f0ff),
            switch_off_bg: rgba(0x2c313cff),
            switch_knob: rgba(0x131519ff),
            signal_ok: rgba(0x4ade80ff),
            signal_err: rgba(0xf87171ff),
        }
    }

    pub fn anodized_silver() -> Self {
        Self {
            mode: ThemeMode::AnodizedSilver,
            window_bg: rgba(0xedf0f4ff),
            elevated_bg: rgba(0xffffffff),
            footer_bg: rgba(0xe2e7eeff),
            selected_bg: rgba(0xffffffff),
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

    pub fn warm_paper() -> Self {
        Self {
            mode: ThemeMode::AnodizedSilver,
            window_bg: rgba(0xf5f2ebff),
            elevated_bg: rgba(0xfdfbf7ff),
            footer_bg: rgba(0xebe6dcff),
            selected_bg: rgba(0xffffffff),
            keycap_bg: rgba(0xf8f5eeff),
            keycap_border: rgba(0x3d35281c),
            window_border: rgba(0x3d35281c),
            specular_top: rgba(0x00000000),
            selected_border: rgba(0x3d352822),
            hairline: rgba(0x3d352814),
            text_primary: rgba(0x231f1aff),
            text_muted: rgba(0x6b6256ff),
            accent_metallic: rgba(0x2e2820ff),
            switch_on_bg: rgba(0x473f34ff),
            switch_off_bg: rgba(0xd4cdc1ff),
            switch_knob: rgba(0xfdfbf7ff),
            signal_ok: rgba(0x15803dff),
            signal_err: rgba(0xb91c1cff),
        }
    }

    pub fn apply_overrides(mut self, spec: &ThemeColorsSpec) -> Self {
        if let Some(c) = spec.window_bg.as_deref().and_then(parse_hex_rgba) {
            self.window_bg = c;
        }
        if let Some(c) = spec.elevated_bg.as_deref().and_then(parse_hex_rgba) {
            self.elevated_bg = c;
        }
        if let Some(c) = spec.footer_bg.as_deref().and_then(parse_hex_rgba) {
            self.footer_bg = c;
        }
        if let Some(c) = spec.selected_bg.as_deref().and_then(parse_hex_rgba) {
            self.selected_bg = c;
        }
        if let Some(c) = spec.keycap_bg.as_deref().and_then(parse_hex_rgba) {
            self.keycap_bg = c;
        }
        if let Some(c) = spec.keycap_border.as_deref().and_then(parse_hex_rgba) {
            self.keycap_border = c;
        }
        if let Some(c) = spec.window_border.as_deref().and_then(parse_hex_rgba) {
            self.window_border = c;
        }
        if let Some(c) = spec.specular_top.as_deref().and_then(parse_hex_rgba) {
            self.specular_top = c;
        }
        if let Some(c) = spec.selected_border.as_deref().and_then(parse_hex_rgba) {
            self.selected_border = c;
        }
        if let Some(c) = spec.hairline.as_deref().and_then(parse_hex_rgba) {
            self.hairline = c;
        }
        if let Some(c) = spec.text_primary.as_deref().and_then(parse_hex_rgba) {
            self.text_primary = c;
        }
        if let Some(c) = spec.text_muted.as_deref().and_then(parse_hex_rgba) {
            self.text_muted = c;
        }
        if let Some(c) = spec.accent_metallic.as_deref().and_then(parse_hex_rgba) {
            self.accent_metallic = c;
        }
        if let Some(c) = spec.switch_on_bg.as_deref().and_then(parse_hex_rgba) {
            self.switch_on_bg = c;
        }
        if let Some(c) = spec.switch_off_bg.as_deref().and_then(parse_hex_rgba) {
            self.switch_off_bg = c;
        }
        if let Some(c) = spec.switch_knob.as_deref().and_then(parse_hex_rgba) {
            self.switch_knob = c;
        }
        if let Some(c) = spec.signal_ok.as_deref().and_then(parse_hex_rgba) {
            self.signal_ok = c;
        }
        if let Some(c) = spec.signal_err.as_deref().and_then(parse_hex_rgba) {
            self.signal_err = c;
        }
        self
    }

    pub fn toggle(self) -> Self {
        match self.mode {
            ThemeMode::SmokedTitanium => Self::anodized_silver(),
            ThemeMode::AnodizedSilver => Self::smoked_titanium(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_builtin_and_custom_theme_json() {
        let tmp = std::env::temp_dir().join(format!(
            "nookim-theme-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let themes_dir = tmp.join("themes");
        fs::create_dir_all(&themes_dir).unwrap();
        fs::write(
            themes_dir.join("nord_slate.json"),
            r##"{
                "id": "nord_slate",
                "name": "北欧板岩",
                "description": "冷蓝暗调",
                "base": "dark",
                "icon_pack": "nord",
                "colors": { "window_bg": "#2e3440", "accent_metallic": "#88c0d0ff" }
            }"##,
        )
        .unwrap();

        let reg = ThemeRegistry::load(&tmp);
        assert!(reg.find("smoked_titanium").is_some());
        assert!(reg.find("warm_paper").is_some());
        let custom = reg.find("nord_slate").expect("custom theme loaded");
        assert!(custom.is_custom);
        assert!(custom.is_dark);
        assert_eq!(custom.icon_pack.as_deref(), Some("nord"));
        assert_eq!(custom.palette.window_bg, rgba(0x2e3440ff));
        assert_eq!(custom.palette.accent_metallic, rgba(0x88c0d0ff));

        let resolved_sys_light =
            reg.resolve(AppearanceMode::System, false, "nord_slate", "warm_paper");
        assert_eq!(resolved_sys_light.id, "warm_paper");
        let resolved_sys_dark =
            reg.resolve(AppearanceMode::System, true, "nord_slate", "warm_paper");
        assert_eq!(resolved_sys_dark.id, "nord_slate");

        let _ = fs::remove_dir_all(&tmp);
    }
}
