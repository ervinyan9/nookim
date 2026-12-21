use std::collections::HashMap;

// Standard Windows Virtual-Key codes (pure constants so the state machine compiles and unit-tests on every OS)
pub const VK_BACK: u16 = 0x08;
pub const VK_TAB: u16 = 0x09;
pub const VK_SHIFT: u16 = 0x10;
pub const VK_CONTROL: u16 = 0x11;
pub const VK_MENU: u16 = 0x12;
pub const VK_ESCAPE: u16 = 0x1B;
pub const VK_SPACE: u16 = 0x20;
pub const VK_END: u16 = 0x23;
pub const VK_HOME: u16 = 0x24;
pub const VK_LEFT: u16 = 0x25;
pub const VK_UP: u16 = 0x26;
pub const VK_RIGHT: u16 = 0x27;
pub const VK_DOWN: u16 = 0x28;
pub const VK_F4: u16 = 0x73;
pub const VK_LSHIFT: u16 = 0xA0;
pub const VK_RSHIFT: u16 = 0xA1;
pub const VK_LCONTROL: u16 = 0xA2;
pub const VK_RCONTROL: u16 = 0xA3;
pub const VK_LMENU: u16 = 0xA4;
pub const VK_RMENU: u16 = 0xA5;

pub const VK_OEM_1: u16 = 0xBA; // ;
pub const VK_OEM_PLUS: u16 = 0xBB; // =
pub const VK_OEM_COMMA: u16 = 0xBC; // ,
pub const VK_OEM_MINUS: u16 = 0xBD; // -
pub const VK_OEM_PERIOD: u16 = 0xBE; // .
pub const VK_OEM_2: u16 = 0xBF; // /
pub const VK_OEM_4: u16 = 0xDB; // [
pub const VK_OEM_6: u16 = 0xDD; // ]
pub const VK_OEM_7: u16 = 0xDE; // '

/// 单次需要通过 `SendInput` 注入的合成按键事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SynthKeyEvent {
    pub vk: u16,
    pub key_up: bool,
    pub extended: bool,
}

impl SynthKeyEvent {
    pub fn down(vk: u16) -> Self {
        Self {
            vk,
            key_up: false,
            extended: is_extended_vk(vk),
        }
    }

    pub fn up(vk: u16) -> Self {
        Self {
            vk,
            key_up: true,
            extended: is_extended_vk(vk),
        }
    }
}

fn is_extended_vk(vk: u16) -> bool {
    matches!(
        vk,
        VK_HOME | VK_END | VK_LEFT | VK_RIGHT | VK_UP | VK_DOWN | VK_RCONTROL | VK_RMENU
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyDecision {
    /// 原样放行物理按键（零干预，如物理 LCtrl+C）
    PassThrough,
    /// 吞掉物理按键，不输出任何事件（如单独按住/松开 LAlt 触发层）
    Swallow,
    /// 吞掉物理按键，并按序注入合成事件序列
    Inject(Vec<SynthKeyEvent>),
    /// 命中独立物理急停组合键（LCtrl + Space + Esc）：释放所有合成修饰键并立刻退出 Worker
    EmergencyStop(Vec<SynthKeyEvent>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveRemap {
    /// 输出 `Ctrl + vk`（释放时对称释放 `vk` 与合成 `Ctrl`）
    CtrlCombo(u16),
    /// 输出单个目标键（如 `Home` / `End`）
    DirectKey(u16),
    /// 正在通过 `LAlt + Tab` 保持系统窗口切换器开启（直到松开物理 `LAlt` 才释放合成 `Alt`）
    AltTab,
    /// 一次性触发型组合（如 `Alt+F4`、`Alt+Space`、`Shift+Home + Backspace`），抬起时静默吞掉
    OneShot,
}

/// 精确复现 `D:\Tools\kanata\mac.kbd` 的无头纯状态机（零 OS 依赖、零 I/O、零卡键对称释放）。
///
/// 规则核对：
/// - 物理 `LAlt` = Mac Command 层；物理 `LCtrl` 完整保留给终端（如 `Ctrl+C`）。
/// - `LAlt+Tab` → `Alt+Tab`（保持 Alt 按住支持连续切窗，松开 LAlt 时自动提交切窗）
/// - `LAlt+Q` → `Alt+F4`
/// - `LAlt+Space` → `Alt+Space`（唤出桌角）
/// - `LAlt+Backspace` → `Shift+Home`, `Backspace`（删除至行首）
/// - `LAlt+←/→` → `Home` / `End`（按住物理 Shift 自动变选区）
/// - `LAlt+↑/↓` → `Ctrl+Home` / `Ctrl+End`
/// - `LAlt + A~Z(除Q)/0~9/符号` → `Ctrl + 对应键`
/// - `LCtrl + Space + Esc` → 独立物理紧急停止（不依赖层状态）
#[derive(Debug, Default)]
pub struct MacKeymapEngine {
    lctrl_phys_down: bool,
    space_phys_down: bool,
    lalt_layer_active: bool,
    synth_alt_held: bool,
    synth_ctrl_refcount: usize,
    active_remaps: HashMap<u16, ActiveRemap>,
    pub remapped_count: u64,
}

impl MacKeymapEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_layer_active(&self) -> bool {
        self.lalt_layer_active
    }

    /// 挂起/暂停/切窗/锁屏/崩溃兜底：强制释放所有尚未抬起的合成按键与修饰键，彻底杜绝卡键。
    pub fn flush_all_synthetic(&mut self) -> Vec<SynthKeyEvent> {
        let mut out = Vec::new();
        for (_, remap) in self.active_remaps.drain() {
            match remap {
                ActiveRemap::CtrlCombo(vk) | ActiveRemap::DirectKey(vk) => {
                    out.push(SynthKeyEvent::up(vk));
                }
                ActiveRemap::AltTab => {
                    out.push(SynthKeyEvent::up(VK_TAB));
                }
                ActiveRemap::OneShot => {}
            }
        }
        if self.synth_ctrl_refcount > 0 {
            self.synth_ctrl_refcount = 0;
            if !self.lctrl_phys_down {
                out.push(SynthKeyEvent::up(VK_LCONTROL));
            }
        }
        if self.synth_alt_held {
            self.synth_alt_held = false;
            out.push(SynthKeyEvent::up(VK_LMENU));
        }
        self.lalt_layer_active = false;
        out
    }

    /// 处理一条物理键盘事件。`active` 为 false 表示当前处于自动挂起（排除应用/管理员窗口）或用户暂停态。
    pub fn process_key(&mut self, vk: u16, is_down: bool, active: bool) -> KeyDecision {
        // 1) 始终追踪物理紧急停止三键（LCtrl + Space + Esc），独立于层状态与暂停态
        if vk == VK_LCONTROL {
            self.lctrl_phys_down = is_down;
        } else if vk == VK_SPACE {
            self.space_phys_down = is_down;
        }

        if is_down && vk == VK_ESCAPE && self.lctrl_phys_down && self.space_phys_down {
            let flush = self.flush_all_synthetic();
            return KeyDecision::EmergencyStop(flush);
        }

        // 2) 若当前已挂起/暂停，仅处理已按下改键的对称抬起，其余物理按键 100% 原样放行
        if !active {
            if !is_down {
                if vk == VK_LMENU && self.lalt_layer_active {
                    let flush = self.flush_all_synthetic();
                    return if flush.is_empty() {
                        KeyDecision::Swallow
                    } else {
                        KeyDecision::Inject(flush)
                    };
                }
                if let Some(events) = self.handle_remapped_key_up(vk) {
                    return if events.is_empty() {
                        KeyDecision::Swallow
                    } else {
                        KeyDecision::Inject(events)
                    };
                }
            }
            return KeyDecision::PassThrough;
        }

        // 3) 物理 LAlt：进入/退出 Mac Command 层
        if vk == VK_LMENU {
            if is_down {
                self.lalt_layer_active = true;
                return KeyDecision::Swallow;
            } else if self.lalt_layer_active {
                self.lalt_layer_active = false;
                let mut out = Vec::new();
                // 若此前用 LAlt+Tab 唤起了切窗器，松开 LAlt 时释放合成 Alt 以确认切窗
                if self.synth_alt_held {
                    self.synth_alt_held = false;
                    out.push(SynthKeyEvent::up(VK_LMENU));
                }
                // 释放合成 Ctrl（若用户先松 LAlt 再松字母键，避免 Ctrl 卡住）
                if self.synth_ctrl_refcount > 0 {
                    self.synth_ctrl_refcount = 0;
                    if !self.lctrl_phys_down {
                        out.push(SynthKeyEvent::up(VK_LCONTROL));
                    }
                }
                return if out.is_empty() {
                    KeyDecision::Swallow
                } else {
                    KeyDecision::Inject(out)
                };
            }
            return KeyDecision::PassThrough;
        }

        // 4) 已改键的物理键抬起（即便用户先松开了 LAlt，仍对称释放目标键）
        if !is_down
            && let Some(events) = self.handle_remapped_key_up(vk)
        {
            return if events.is_empty() {
                KeyDecision::Swallow
            } else {
                KeyDecision::Inject(events)
            };
        }

        // 5) 未按住 LAlt 时，所有按键原样透传（物理 LCtrl 完整保留！）
        if !self.lalt_layer_active {
            return KeyDecision::PassThrough;
        }

        // 6) LAlt 层激活态下的按键映射（严格对齐 D:\Tools\kanata\mac.kbd）
        if is_down {
            self.handle_layer_key_down(vk)
        } else {
            KeyDecision::PassThrough
        }
    }

    fn handle_remapped_key_up(&mut self, vk: u16) -> Option<Vec<SynthKeyEvent>> {
        let remap = self.active_remaps.remove(&vk)?;
        let mut out = Vec::new();
        match remap {
            ActiveRemap::CtrlCombo(target_vk) => {
                out.push(SynthKeyEvent::up(target_vk));
                if self.synth_ctrl_refcount > 0 {
                    self.synth_ctrl_refcount -= 1;
                    if self.synth_ctrl_refcount == 0 && !self.lctrl_phys_down {
                        out.push(SynthKeyEvent::up(VK_LCONTROL));
                    }
                }
            }
            ActiveRemap::DirectKey(target_vk) => {
                out.push(SynthKeyEvent::up(target_vk));
            }
            ActiveRemap::AltTab => {
                out.push(SynthKeyEvent::up(VK_TAB));
            }
            ActiveRemap::OneShot => {}
        }
        Some(out)
    }

    fn handle_layer_key_down(&mut self, vk: u16) -> KeyDecision {
        // LAlt + Tab -> Alt + Tab（保持 Alt 直到松开物理 LAlt）
        if vk == VK_TAB {
            let mut out = Vec::new();
            if !self.synth_alt_held {
                self.synth_alt_held = true;
                out.push(SynthKeyEvent::down(VK_LMENU));
            }
            out.push(SynthKeyEvent::down(VK_TAB));
            self.active_remaps.insert(vk, ActiveRemap::AltTab);
            self.remapped_count += 1;
            return KeyDecision::Inject(out);
        }

        // LAlt + Q -> Alt + F4
        if vk == b'Q' as u16 {
            self.active_remaps.insert(vk, ActiveRemap::OneShot);
            self.remapped_count += 1;
            return KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LMENU),
                SynthKeyEvent::down(VK_F4),
                SynthKeyEvent::up(VK_F4),
                SynthKeyEvent::up(VK_LMENU),
            ]);
        }

        // LAlt + Space -> Alt + Space（唤出桌角）
        if vk == VK_SPACE {
            self.active_remaps.insert(vk, ActiveRemap::OneShot);
            self.remapped_count += 1;
            return KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LMENU),
                SynthKeyEvent::down(VK_SPACE),
                SynthKeyEvent::up(VK_SPACE),
                SynthKeyEvent::up(VK_LMENU),
            ]);
        }

        // LAlt + Backspace -> Shift+Home, Backspace（删除至行首 @del-line）
        if vk == VK_BACK {
            self.active_remaps.insert(vk, ActiveRemap::OneShot);
            self.remapped_count += 1;
            return KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LSHIFT),
                SynthKeyEvent::down(VK_HOME),
                SynthKeyEvent::up(VK_HOME),
                SynthKeyEvent::up(VK_LSHIFT),
                SynthKeyEvent::down(VK_BACK),
                SynthKeyEvent::up(VK_BACK),
            ]);
        }

        // LAlt + Left / Right -> Home / End
        if vk == VK_LEFT || vk == VK_RIGHT {
            let target = if vk == VK_LEFT { VK_HOME } else { VK_END };
            self.active_remaps.insert(vk, ActiveRemap::DirectKey(target));
            self.remapped_count += 1;
            return KeyDecision::Inject(vec![SynthKeyEvent::down(target)]);
        }

        // LAlt + Up / Down -> Ctrl+Home / Ctrl+End
        if vk == VK_UP || vk == VK_DOWN {
            let target = if vk == VK_UP { VK_HOME } else { VK_END };
            return self.emit_ctrl_combo(vk, target);
        }

        // LAlt + 其余 mac.kbd 字母/数字/标点 -> Ctrl + 对应键
        if is_ctrl_mapped_vk(vk) {
            return self.emit_ctrl_combo(vk, vk);
        }

        // 未在 mac.kbd 中重映射的键（如 Shift 修饰键本身）原样放行，天然支持 LAlt+Shift+Z 等组合
        KeyDecision::PassThrough
    }

    fn emit_ctrl_combo(&mut self, phys_vk: u16, target_vk: u16) -> KeyDecision {
        let mut out = Vec::new();
        let already_down = self.active_remaps.contains_key(&phys_vk);
        if !already_down {
            if self.synth_ctrl_refcount == 0 && !self.lctrl_phys_down {
                out.push(SynthKeyEvent::down(VK_LCONTROL));
            }
            self.synth_ctrl_refcount += 1;
            self.active_remaps
                .insert(phys_vk, ActiveRemap::CtrlCombo(target_vk));
            self.remapped_count += 1;
        }
        out.push(SynthKeyEvent::down(target_vk));
        KeyDecision::Inject(out)
    }
}

fn is_ctrl_mapped_vk(vk: u16) -> bool {
    matches!(
        vk,
        // A..Z excluding Q (Q is Alt+F4)
        0x41..=0x50
            | 0x52..=0x5A
            // 0..9
            | 0x30..=0x39
            // ; = , - . / [ ] '
            | VK_OEM_1
            | VK_OEM_PLUS
            | VK_OEM_COMMA
            | VK_OEM_MINUS
            | VK_OEM_PERIOD
            | VK_OEM_2
            | VK_OEM_4
            | VK_OEM_6
            | VK_OEM_7
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_lctrl_c_passes_through_untouched_for_terminal() {
        let mut eng = MacKeymapEngine::new();
        assert_eq!(eng.process_key(VK_LCONTROL, true, true), KeyDecision::PassThrough);
        assert_eq!(eng.process_key(b'C' as u16, true, true), KeyDecision::PassThrough);
        assert_eq!(eng.process_key(b'C' as u16, false, true), KeyDecision::PassThrough);
        assert_eq!(eng.process_key(VK_LCONTROL, false, true), KeyDecision::PassThrough);
    }

    #[test]
    fn lalt_c_maps_to_ctrl_c_and_releases_cleanly_even_if_lalt_released_first() {
        let mut eng = MacKeymapEngine::new();
        assert_eq!(eng.process_key(VK_LMENU, true, true), KeyDecision::Swallow);
        assert_eq!(
            eng.process_key(b'C' as u16, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LCONTROL),
                SynthKeyEvent::down(b'C' as u16),
            ])
        );
        // 先松开 LAlt：立刻释放合成 Ctrl 防卡键
        assert_eq!(
            eng.process_key(VK_LMENU, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(VK_LCONTROL)])
        );
        // 后松开 C：对称释放 C
        assert_eq!(
            eng.process_key(b'C' as u16, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(b'C' as u16)])
        );
    }

    #[test]
    fn lalt_tab_keeps_alt_held_until_lalt_up() {
        let mut eng = MacKeymapEngine::new();
        assert_eq!(eng.process_key(VK_LMENU, true, true), KeyDecision::Swallow);
        assert_eq!(
            eng.process_key(VK_TAB, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LMENU),
                SynthKeyEvent::down(VK_TAB),
            ])
        );
        assert_eq!(
            eng.process_key(VK_TAB, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(VK_TAB)])
        );
        // 第二次按 Tab：不再重复按 Alt
        assert_eq!(
            eng.process_key(VK_TAB, true, true),
            KeyDecision::Inject(vec![SynthKeyEvent::down(VK_TAB)])
        );
        assert_eq!(
            eng.process_key(VK_TAB, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(VK_TAB)])
        );
        // 松开 LAlt：释放 Alt 提交切窗
        assert_eq!(
            eng.process_key(VK_LMENU, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(VK_LMENU)])
        );
    }

    #[test]
    fn lalt_backspace_and_arrows_and_q_and_space_match_mac_kbd() {
        let mut eng = MacKeymapEngine::new();
        eng.process_key(VK_LMENU, true, true);

        // LAlt + Backspace -> Shift+Home, Backspace
        assert_eq!(
            eng.process_key(VK_BACK, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LSHIFT),
                SynthKeyEvent::down(VK_HOME),
                SynthKeyEvent::up(VK_HOME),
                SynthKeyEvent::up(VK_LSHIFT),
                SynthKeyEvent::down(VK_BACK),
                SynthKeyEvent::up(VK_BACK),
            ])
        );
        assert_eq!(eng.process_key(VK_BACK, false, true), KeyDecision::Swallow);

        // LAlt + Q -> Alt+F4
        assert_eq!(
            eng.process_key(b'Q' as u16, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LMENU),
                SynthKeyEvent::down(VK_F4),
                SynthKeyEvent::up(VK_F4),
                SynthKeyEvent::up(VK_LMENU),
            ])
        );

        // LAlt + Space -> Alt+Space
        assert_eq!(
            eng.process_key(VK_SPACE, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LMENU),
                SynthKeyEvent::down(VK_SPACE),
                SynthKeyEvent::up(VK_SPACE),
                SynthKeyEvent::up(VK_LMENU),
            ])
        );

        // LAlt + Left -> Home
        assert_eq!(
            eng.process_key(VK_LEFT, true, true),
            KeyDecision::Inject(vec![SynthKeyEvent::down(VK_HOME)])
        );
        assert_eq!(
            eng.process_key(VK_LEFT, false, true),
            KeyDecision::Inject(vec![SynthKeyEvent::up(VK_HOME)])
        );

        // LAlt + Down -> Ctrl+End
        assert_eq!(
            eng.process_key(VK_DOWN, true, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::down(VK_LCONTROL),
                SynthKeyEvent::down(VK_END),
            ])
        );
        assert_eq!(
            eng.process_key(VK_DOWN, false, true),
            KeyDecision::Inject(vec![
                SynthKeyEvent::up(VK_END),
                SynthKeyEvent::up(VK_LCONTROL),
            ])
        );
    }

    #[test]
    fn emergency_stop_combo_works_even_when_paused_and_flushes_modifiers() {
        let mut eng = MacKeymapEngine::new();
        eng.process_key(VK_LMENU, true, true);
        eng.process_key(b'V' as u16, true, true);

        eng.process_key(VK_LCONTROL, true, false);
        eng.process_key(VK_SPACE, true, false);
        let decision = eng.process_key(VK_ESCAPE, true, false);
        assert!(matches!(decision, KeyDecision::EmergencyStop(_)));
        assert!(!eng.is_layer_active());
    }
}
