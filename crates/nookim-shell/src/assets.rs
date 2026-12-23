use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

/// 内置矢量资产源：严格对齐 design/brand/master/mark.svg 与 design/design-kit.html 的 20×20 Solid-First 图标体系。
pub struct NookimAssets;

const BRAND_MARK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none">
  <path d="M5 19V8A3 3 0 0 1 8 5H19" stroke="currentColor" stroke-width="3.5" stroke-linecap="round" stroke-linejoin="round"/>
  <circle cx="17.25" cy="17.25" r="2.75" fill="currentColor"/>
</svg>"#;

const ICON_SEARCH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M9 2.5a6.5 6.5 0 1 0 3.85 11.73l3.44 3.44a1.25 1.25 0 0 0 1.77-1.77l-3.44-3.44A6.5 6.5 0 0 0 9 2.5ZM4.5 9a4.5 4.5 0 1 1 9 0 4.5 4.5 0 0 1-9 0Z" fill="currentColor"/>
</svg>"#;

const ICON_GLOBE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <circle cx="10" cy="10" r="7.2" stroke="currentColor" stroke-width="1.8"/>
  <ellipse cx="10" cy="10" rx="3.3" ry="7.2" stroke="currentColor" stroke-width="1.6"/>
  <path d="M3 10h14" stroke="currentColor" stroke-width="1.6"/>
</svg>"#;

const ICON_TERMINAL: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M4 3h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2Zm1.4 4.1a.95.95 0 0 0 0 1.35L7.1 10l-1.7 1.55a.95.95 0 1 0 1.28 1.4l2.45-2.25a.95.95 0 0 0 0-1.4L6.68 7.05a.95.95 0 0 0-1.28.05ZM10.5 11.6a.95.95 0 1 0 0 1.9h3.8a.95.95 0 1 0 0-1.9h-3.8Z" fill="currentColor"/>
</svg>"#;

const ICON_SHIELD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M10.45 2.1a1.2 1.2 0 0 0-.9 0L3.7 4.4A1.2 1.2 0 0 0 3 5.5v4.3c0 4.3 2.9 7.3 6.7 8.6a1.1 1.1 0 0 0 .6 0c3.8-1.3 6.7-4.3 6.7-8.6V5.5a1.2 1.2 0 0 0-.7-1.1l-5.85-2.3Zm3.1 6.3a1 1 0 0 0-1.42-1.42L9.2 9.9 7.87 8.58A1 1 0 0 0 6.45 10l2.04 2.04a1 1 0 0 0 1.42 0l3.64-3.64Z" fill="currentColor"/>
</svg>"#;

const ICON_SETTINGS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M9.1 2.2a1.8 1.8 0 0 1 1.8 0l5.9 3.4a1.8 1.8 0 0 1 .9 1.56v5.68a1.8 1.8 0 0 1-.9 1.56l-5.9 3.4a1.8 1.8 0 0 1-1.8 0l-5.9-3.4a1.8 1.8 0 0 1-.9-1.56V7.16a1.8 1.8 0 0 1 .9-1.56l5.9-3.4ZM10 7.2a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 0 0 0-5.6Z" fill="currentColor"/>
</svg>"#;

const ICON_EXTERNAL_LINK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M10 4H4.5A1.5 1.5 0 0 0 3 5.5v10A1.5 1.5 0 0 0 4.5 17h10a1.5 1.5 0 0 0 1.5-1.5V10" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
  <path d="M12 3h5v5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M9.5 10.5 16.5 3.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_ARROW_LEFT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M16 10H4.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
  <path d="M9.5 5 4.5 10l5 5" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_FOLDER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M2 5a2 2 0 0 1 2-2h3.7c.6 0 1.15.28 1.52.76L10.4 5.2H16a2 2 0 0 1 2 2V15a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V5Zm2 3.2v1.3h12V8.2H4Z" fill="currentColor"/>
</svg>"#;

const ICON_LAYOUT_GRID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="2" y="2" width="7" height="7" rx="1.75" fill="currentColor"/>
  <rect x="11" y="2" width="7" height="7" rx="1.75" fill="currentColor"/>
  <rect x="2" y="11" width="7" height="7" rx="1.75" fill="currentColor"/>
  <circle cx="14.5" cy="14.5" r="3.5" fill="currentColor"/>
</svg>"#;

const ICON_CROP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M5.5 2.5v10.5A1.5 1.5 0 0 0 7 14.5h10.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
  <path d="M2.5 5.5H13A1.5 1.5 0 0 1 14.5 7v10.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_SLIDERS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M3 6h14M3 14h14" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
  <rect x="10.5" y="3.5" width="4.5" height="5" rx="1.2" fill="currentColor"/>
  <rect x="5" y="11.5" width="4.5" height="5" rx="1.2" fill="currentColor"/>
</svg>"#;

const ICON_COMMAND: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M7.5 7.5V5.3a2.3 2.3 0 1 0-2.3 2.2h2.3Zm5 0V5.3a2.3 2.3 0 1 1 2.3 2.2h-2.3Zm0 5v2.2a2.3 2.3 0 1 0 2.3-2.2h-2.3Zm-5 0v2.2a2.3 2.3 0 1 1-2.3-2.2h2.3Zm0-5h5v5h-5v-5Z" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"/>
</svg>"#;

const ICON_COPY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="7" y="7" width="10" height="10" rx="2" fill="currentColor"/>
  <path d="M13 5V4.5A1.5 1.5 0 0 0 11.5 3h-7A1.5 1.5 0 0 0 3 4.5v7A1.5 1.5 0 0 0 4.5 13H5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_X: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M5.5 5.5 14.5 14.5M14.5 5.5 5.5 14.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_ALERT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M8.5 3.3a1.75 1.75 0 0 1 3 0l6.2 10.9A1.75 1.75 0 0 1 16.2 17H3.8a1.75 1.75 0 0 1-1.5-2.8L8.5 3.3ZM10 7a1 1 0 0 0-1 1v3.2a1 1 0 1 0 2 0V8a1 1 0 0 0-1-1Zm0 6.1a1.15 1.15 0 1 0 0 2.3 1.15 1.15 0 0 0 0-2.3Z" fill="currentColor"/>
</svg>"#;

const ICON_CLIPBOARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="6.5" y="1.8" width="7" height="3.2" rx="1.2" fill="currentColor"/>
  <path fill-rule="evenodd" clip-rule="evenodd" d="M5.2 3.5H5a2 2 0 0 0-2 2V16a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V5.5a2 2 0 0 0-2-2h-.2V5a1.6 1.6 0 0 1-1.6 1.6H6.8A1.6 1.6 0 0 1 5.2 5V3.5ZM6.5 9.5h7v1.8h-7V9.5Zm0 3.5h4.8v1.8H6.5V13Z" fill="currentColor"/>
</svg>"#;

const ICON_PIN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M6.2 2.5h7.6a1 1 0 0 1 .95 1.3l-1.15 3.7 2.1 2.2a1 1 0 0 1-.73 1.7H5.03a1 1 0 0 1-.73-1.7l2.1-2.2-1.15-3.7a1 1 0 0 1 .95-1.3Z" fill="currentColor"/>
  <path d="M10 11.4V18" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_TRASH: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M7.5 2h5a1 1 0 0 1 1 1v1H16a1 1 0 1 1 0 2H4a1 1 0 1 1 0-2h2.5V3a1 1 0 0 1 1-1Z" fill="currentColor"/>
  <path fill-rule="evenodd" clip-rule="evenodd" d="M4.8 7.5h10.4l-.75 8.8A1.8 1.8 0 0 1 12.66 18H7.34a1.8 1.8 0 0 1-1.79-1.7L4.8 7.5Zm3.5 2.5a.9.9 0 0 0-.9.9v3.6a.9.9 0 1 0 1.8 0v-3.6a.9.9 0 0 0-.9-.9Zm3.4 0a.9.9 0 0 0-.9.9v3.6a.9.9 0 1 0 1.8 0v-3.6a.9.9 0 0 0-.9-.9Z" fill="currentColor"/>
</svg>"#;

const ICON_BRACES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M7.5 3.5H6.2a1.5 1.5 0 0 0-1.5 1.5v3.2a1.6 1.6 0 0 1-1.5 1.8 1.6 1.6 0 0 1 1.5 1.8V15a1.5 1.5 0 0 0 1.5 1.5h1.3M12.5 3.5h1.3a1.5 1.5 0 0 1 1.5 1.5v3.2a1.6 1.6 0 0 0 1.5 1.8 1.6 1.6 0 0 0-1.5 1.8V15a1.5 1.5 0 0 1-1.5 1.5h-1.3" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_CLOCK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M10 2a8 8 0 1 0 0 16 8 8 0 0 0 0-16Zm0 3.2a1 1 0 0 0-1 1v4a1 1 0 0 0 .5.86l2.8 1.6a1 1 0 1 0 1-1.73L11 9.6V6.2a1 1 0 0 0-1-1Z" fill="currentColor"/>
</svg>"#;

const ICON_SPARKLES: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M9.5 2.2 11.4 7.6 16.8 9.5l-5.4 1.9-1.9 5.4-1.9-5.4-5.4-1.9 5.4-1.9 1.9-5.4Z" fill="currentColor"/>
  <circle cx="15.8" cy="4.2" r="1.7" fill="currentColor"/>
</svg>"#;

const ICON_KEYBOARD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path fill-rule="evenodd" clip-rule="evenodd" d="M3.5 4h13A2.5 2.5 0 0 1 19 6.5v7a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 1 13.5v-7A2.5 2.5 0 0 1 3.5 4ZM4 7h2.2v2.2H4V7Zm3.5 0h2.2v2.2H7.5V7ZM11 7h2.2v2.2H11V7Zm3.5 0H16v2.2h-1.5V7ZM6 11.4h8v1.8H6v-1.8Z" fill="currentColor"/>
</svg>"#;

const ICON_RECT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="3" y="4" width="14" height="12" rx="2" stroke="currentColor" stroke-width="2"/>
</svg>"#;

const ICON_ARROW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M4.5 15.5 15 5" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>
  <path d="M8.5 5H15v6.5" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_MOSAIC: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="3" y="3" width="4.4" height="4.4" rx="0.8" fill="currentColor"/>
  <rect x="12.6" y="3" width="4.4" height="4.4" rx="0.8" fill="currentColor"/>
  <rect x="7.8" y="7.8" width="4.4" height="4.4" rx="0.8" fill="currentColor"/>
  <rect x="3" y="12.6" width="4.4" height="4.4" rx="0.8" fill="currentColor"/>
  <rect x="12.6" y="12.6" width="4.4" height="4.4" rx="0.8" fill="currentColor"/>
</svg>"#;

const ICON_SAVE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M10 3v9.5M6.5 9.2 10 12.8l3.5-3.6" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M4 15.8h12" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>
</svg>"#;

const ICON_UNDO: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M6.8 6.5 3.5 9.6l3.3 3.1" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/>
  <path d="M4 9.6h7.2a4.3 4.3 0 1 1 0 8.6H8.5" stroke="currentColor" stroke-width="2" stroke-linecap="round"/>
</svg>"#;

const ICON_LAPTOP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <rect x="3.2" y="4" width="13.6" height="9.4" rx="1.8" stroke="currentColor" stroke-width="1.9"/>
  <path d="M1.8 15.8h16.4" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"/>
</svg>"#;

const ICON_ELLIPSE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <ellipse cx="10" cy="10" rx="7" ry="6" stroke="currentColor" stroke-width="2"/>
</svg>"#;

const ICON_HIGHLIGHTER: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="m11.8 3.5 4.7 4.7-6.6 6.6H5.2v-4.7l6.6-6.6Z" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"/>
  <path d="M3.2 17h13.6" stroke="currentColor" stroke-width="2.4" stroke-linecap="round"/>
</svg>"#;

const ICON_PEN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M13.6 3.4a1.9 1.9 0 0 1 2.7 2.7L7.2 15.2 3.5 16.2l1-3.7 9.1-9.1Z" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"/>
</svg>"#;

const ICON_TEXT: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M4 5V3.8h12V5M10 3.8v12.4M7.3 16.2h5.4" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_CHECK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M4.2 10.4 8.2 14.4 16 6.2" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_BOOKMARK: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="M5 3.2h10A1.3 1.3 0 0 1 16.3 4.5v12.3l-6.3-3.9-6.3 3.9V4.5A1.3 1.3 0 0 1 5 3.2Z" stroke="currentColor" stroke-width="1.9" stroke-linejoin="round"/>
</svg>"#;

const ICON_STEP: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <circle cx="10" cy="10" r="7.5" stroke="currentColor" stroke-width="1.9"/>
  <path d="M8.5 7.4 10.5 6v8M8.3 14h4.2" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

const ICON_PIPETTE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none">
  <path d="m11.5 5 3.5 3.5M13.2 3.3a2.4 2.4 0 0 1 3.5 3.5l-1.9 1.9-3.5-3.5 1.9-1.9Z" fill="currentColor"/>
  <path d="M12.2 6.8 5.2 13.8l-1.7 2.7 2.7-1.7 7-7" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
</svg>"#;

/// 将模块返回的短图标代号映射为内置矢量路径。
pub fn resolve_icon_path(icon_key: &str) -> &'static str {
    match icon_key {
        "web" | "globe" | "url" => "icons/globe.svg",
        "sh" | "terminal" | "cmd" | "run" => "icons/terminal.svg",
        "ax" | "shield" | "perm" => "icons/shield.svg",
        "cap" | "crop" | "capture" => "icons/crop.svg",
        "folder" | "dir" | "workspace" => "icons/folder.svg",
        "app" | "grid" | "launcher" => "icons/layout-grid.svg",
        "settings" => "icons/settings.svg",
        "command" | "hotkey" => "icons/command.svg",
        "keyboard" | "keymap" => "icons/keyboard.svg",
        "sliders" | "module" => "icons/sliders.svg",
        "clipboard" | "clip" => "icons/clipboard.svg",
        "pin" => "icons/pin.svg",
        "trash" => "icons/trash.svg",
        "braces" | "json" => "icons/braces.svg",
        "clock" | "timestamp" => "icons/clock.svg",
        "sparkles" => "icons/sparkles.svg",
        "copy" => "icons/copy.svg",
        "bookmark" | "bm" => "icons/bookmark.svg",
        "alert" | "warn" => "icons/alert-triangle.svg",
        "open" | "external" => "icons/external-link.svg",
        _ => "icons/layout-grid.svg",
    }
}

impl AssetSource for NookimAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bytes: Option<&'static [u8]> = match path {
            "brand/mark.svg" => Some(BRAND_MARK_SVG),
            "icons/search.svg" => Some(ICON_SEARCH),
            "icons/globe.svg" => Some(ICON_GLOBE),
            "icons/terminal.svg" => Some(ICON_TERMINAL),
            "icons/shield.svg" => Some(ICON_SHIELD),
            "icons/settings.svg" => Some(ICON_SETTINGS),
            "icons/external-link.svg" => Some(ICON_EXTERNAL_LINK),
            "icons/arrow-left.svg" => Some(ICON_ARROW_LEFT),
            "icons/folder.svg" => Some(ICON_FOLDER),
            "icons/layout-grid.svg" => Some(ICON_LAYOUT_GRID),
            "icons/crop.svg" => Some(ICON_CROP),
            "icons/sliders.svg" => Some(ICON_SLIDERS),
            "icons/command.svg" => Some(ICON_COMMAND),
            "icons/copy.svg" => Some(ICON_COPY),
            "icons/x.svg" => Some(ICON_X),
            "icons/alert-triangle.svg" => Some(ICON_ALERT),
            "icons/clipboard.svg" => Some(ICON_CLIPBOARD),
            "icons/pin.svg" => Some(ICON_PIN),
            "icons/trash.svg" => Some(ICON_TRASH),
            "icons/braces.svg" => Some(ICON_BRACES),
            "icons/clock.svg" => Some(ICON_CLOCK),
            "icons/sparkles.svg" => Some(ICON_SPARKLES),
            "icons/keyboard.svg" => Some(ICON_KEYBOARD),
            "icons/rect.svg" => Some(ICON_RECT),
            "icons/arrow.svg" => Some(ICON_ARROW),
            "icons/mosaic.svg" => Some(ICON_MOSAIC),
            "icons/save.svg" => Some(ICON_SAVE),
            "icons/undo.svg" => Some(ICON_UNDO),
            "icons/laptop.svg" => Some(ICON_LAPTOP),
            "icons/ellipse.svg" => Some(ICON_ELLIPSE),
            "icons/highlighter.svg" => Some(ICON_HIGHLIGHTER),
            "icons/pen.svg" => Some(ICON_PEN),
            "icons/text.svg" => Some(ICON_TEXT),
            "icons/check.svg" => Some(ICON_CHECK),
            "icons/bookmark.svg" => Some(ICON_BOOKMARK),
            "icons/step.svg" => Some(ICON_STEP),
            "icons/pipette.svg" => Some(ICON_PIPETTE),
            _ => None,
        };
        Ok(bytes.map(Cow::Borrowed))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![
            "brand/mark.svg".into(),
            "icons/search.svg".into(),
            "icons/globe.svg".into(),
            "icons/terminal.svg".into(),
            "icons/shield.svg".into(),
            "icons/settings.svg".into(),
            "icons/external-link.svg".into(),
            "icons/arrow-left.svg".into(),
            "icons/folder.svg".into(),
            "icons/layout-grid.svg".into(),
            "icons/crop.svg".into(),
            "icons/sliders.svg".into(),
            "icons/command.svg".into(),
            "icons/copy.svg".into(),
            "icons/x.svg".into(),
            "icons/alert-triangle.svg".into(),
            "icons/clipboard.svg".into(),
            "icons/pin.svg".into(),
            "icons/trash.svg".into(),
            "icons/braces.svg".into(),
            "icons/clock.svg".into(),
            "icons/sparkles.svg".into(),
            "icons/keyboard.svg".into(),
            "icons/rect.svg".into(),
            "icons/arrow.svg".into(),
            "icons/mosaic.svg".into(),
            "icons/save.svg".into(),
            "icons/undo.svg".into(),
            "icons/laptop.svg".into(),
            "icons/ellipse.svg".into(),
            "icons/highlighter.svg".into(),
            "icons/pen.svg".into(),
            "icons/text.svg".into(),
            "icons/check.svg".into(),
            "icons/bookmark.svg".into(),
            "icons/step.svg".into(),
            "icons/pipette.svg".into(),
        ])
    }
}
