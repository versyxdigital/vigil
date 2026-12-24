//! Native keyboard shortcuts and scroll navigation for the compact Slint
//! window.
//!
//! Kept platform-neutral so every key binding, modifier combination,
//! auto-repeat rule, and HUD-mode gate is tested on every OS, while
//! ``host.rs`` feeds it Windows virtual-key codes from ``WM_KEYDOWN``.

// Windows virtual-key codes (``winuser.h``).
pub const VK_ESCAPE: u32 = 0x1B;
pub const VK_SPACE: u32 = 0x20;
pub const VK_PRIOR: u32 = 0x21;
pub const VK_NEXT: u32 = 0x22;
pub const VK_END: u32 = 0x23;
pub const VK_HOME: u32 = 0x24;
pub const VK_UP: u32 = 0x26;
pub const VK_DOWN: u32 = 0x28;
pub const VK_1: u32 = 0x31;
pub const VK_2: u32 = 0x32;
pub const VK_3: u32 = 0x33;
pub const VK_C: u32 = 0x43;
pub const VK_F: u32 = 0x46;
pub const VK_H: u32 = 0x48;
pub const VK_M: u32 = 0x4D;
pub const VK_P: u32 = 0x50;
pub const VK_R: u32 = 0x52;
pub const VK_T: u32 = 0x54;
pub const VK_NUMPAD1: u32 = 0x61;
pub const VK_NUMPAD2: u32 = 0x62;
pub const VK_NUMPAD3: u32 = 0x63;
pub const VK_OEM_COMMA: u32 = 0xBC;

/// Modifier keys held at the moment a key press arrives.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub struct Modifiers {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub win: bool,
}

impl Modifiers {
    const fn none(self) -> bool {
        !self.ctrl && !self.shift && !self.alt && !self.win
    }

    const fn ctrl_only(self) -> bool {
        self.ctrl && !self.shift && !self.alt && !self.win
    }

    const fn ctrl_shift_only(self) -> bool {
        self.ctrl && self.shift && !self.alt && !self.win
    }
}

/// Logical compact-window actions triggered from the keyboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(windows), allow(dead_code))]
pub enum Shortcut {
    Hide,
    ToggleLive,
    TogglePin,
    ToggleHud,
    ToggleTheme,
    OpenFull,
    OpenSettings,
    CopyDiagnostics,
    RecheckServices,
    SparkSpan1m,
    SparkSpan5m,
    SparkSpan15m,
    ToggleSparkTemps,
    ScrollLineUp,
    ScrollLineDown,
    ScrollPageUp,
    ScrollPageDown,
    ScrollTop,
    ScrollBottom,
}

/// Maps a Windows virtual-key press to a compact-window ``Shortcut``.
///
/// Auto-repeat is accepted only for continuous scroll keys (``Up``, ``Down``,
/// ``PageUp``, ``PageDown``); toggle and window actions ignore repeats so
/// holding a key never flickers state. Compact-only actions (``Space``,
/// ``R``, and scroll keys) return ``None`` while collapsed into HUD mode.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn resolve(vk: u32, mods: Modifiers, repeated: bool, hud: bool) -> Option<Shortcut> {
    if !hud && mods.none() {
        match vk {
            VK_UP => return Some(Shortcut::ScrollLineUp),
            VK_DOWN => return Some(Shortcut::ScrollLineDown),
            VK_PRIOR => return Some(Shortcut::ScrollPageUp),
            VK_NEXT => return Some(Shortcut::ScrollPageDown),
            _ => {}
        }
    }
    if repeated {
        return None;
    }
    if mods.ctrl_only() && vk == VK_OEM_COMMA {
        return Some(Shortcut::OpenSettings);
    }
    if mods.ctrl_shift_only() && vk == VK_C {
        return Some(Shortcut::CopyDiagnostics);
    }
    if !mods.none() {
        return None;
    }
    match vk {
        VK_ESCAPE => Some(Shortcut::Hide),
        VK_P => Some(Shortcut::TogglePin),
        VK_H => Some(Shortcut::ToggleHud),
        VK_T => Some(Shortcut::ToggleTheme),
        VK_F => Some(Shortcut::OpenFull),
        VK_SPACE if !hud => Some(Shortcut::ToggleLive),
        VK_R if !hud => Some(Shortcut::RecheckServices),
        VK_1 | VK_NUMPAD1 if !hud => Some(Shortcut::SparkSpan1m),
        VK_2 | VK_NUMPAD2 if !hud => Some(Shortcut::SparkSpan5m),
        VK_3 | VK_NUMPAD3 if !hud => Some(Shortcut::SparkSpan15m),
        VK_M if !hud => Some(Shortcut::ToggleSparkTemps),
        VK_HOME if !hud => Some(Shortcut::ScrollTop),
        VK_END if !hud => Some(Shortcut::ScrollBottom),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_all_compact_shortcuts_and_scroll_keys() {
        let none = Modifiers::default();
        let ctrl = Modifiers { ctrl: true, ..none };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..none
        };

        let cases = [
            (VK_ESCAPE, none, Shortcut::Hide),
            (VK_SPACE, none, Shortcut::ToggleLive),
            (VK_P, none, Shortcut::TogglePin),
            (VK_H, none, Shortcut::ToggleHud),
            (VK_T, none, Shortcut::ToggleTheme),
            (VK_F, none, Shortcut::OpenFull),
            (VK_OEM_COMMA, ctrl, Shortcut::OpenSettings),
            (VK_C, ctrl_shift, Shortcut::CopyDiagnostics),
            (VK_R, none, Shortcut::RecheckServices),
            (VK_1, none, Shortcut::SparkSpan1m),
            (VK_NUMPAD1, none, Shortcut::SparkSpan1m),
            (VK_2, none, Shortcut::SparkSpan5m),
            (VK_NUMPAD2, none, Shortcut::SparkSpan5m),
            (VK_3, none, Shortcut::SparkSpan15m),
            (VK_NUMPAD3, none, Shortcut::SparkSpan15m),
            (VK_M, none, Shortcut::ToggleSparkTemps),
            (VK_UP, none, Shortcut::ScrollLineUp),
            (VK_DOWN, none, Shortcut::ScrollLineDown),
            (VK_PRIOR, none, Shortcut::ScrollPageUp),
            (VK_NEXT, none, Shortcut::ScrollPageDown),
            (VK_HOME, none, Shortcut::ScrollTop),
            (VK_END, none, Shortcut::ScrollBottom),
        ];
        for (vk, mods, expected) in cases {
            assert_eq!(resolve(vk, mods, false, false), Some(expected));
        }
    }

    #[test]
    fn hud_mode_keeps_window_shortcuts_and_disables_compact_only_keys() {
        let none = Modifiers::default();
        let ctrl = Modifiers { ctrl: true, ..none };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..none
        };

        assert_eq!(resolve(VK_ESCAPE, none, false, true), Some(Shortcut::Hide));
        assert_eq!(resolve(VK_P, none, false, true), Some(Shortcut::TogglePin));
        assert_eq!(resolve(VK_H, none, false, true), Some(Shortcut::ToggleHud));
        assert_eq!(
            resolve(VK_T, none, false, true),
            Some(Shortcut::ToggleTheme)
        );
        assert_eq!(resolve(VK_F, none, false, true), Some(Shortcut::OpenFull));
        assert_eq!(
            resolve(VK_OEM_COMMA, ctrl, false, true),
            Some(Shortcut::OpenSettings)
        );
        assert_eq!(
            resolve(VK_C, ctrl_shift, false, true),
            Some(Shortcut::CopyDiagnostics)
        );

        for vk in [
            VK_SPACE, VK_R, VK_1, VK_2, VK_3, VK_NUMPAD1, VK_NUMPAD2, VK_NUMPAD3, VK_M, VK_UP,
            VK_DOWN, VK_PRIOR, VK_NEXT, VK_HOME, VK_END,
        ] {
            assert_eq!(resolve(vk, none, false, true), None);
        }
    }

    #[test]
    fn auto_repeat_is_allowed_only_for_incremental_scrolling() {
        let none = Modifiers::default();
        let ctrl = Modifiers { ctrl: true, ..none };
        let ctrl_shift = Modifiers {
            ctrl: true,
            shift: true,
            ..none
        };

        for (vk, expected) in [
            (VK_UP, Shortcut::ScrollLineUp),
            (VK_DOWN, Shortcut::ScrollLineDown),
            (VK_PRIOR, Shortcut::ScrollPageUp),
            (VK_NEXT, Shortcut::ScrollPageDown),
        ] {
            assert_eq!(resolve(vk, none, true, false), Some(expected));
            assert_eq!(resolve(vk, none, true, true), None);
        }

        for (vk, mods) in [
            (VK_ESCAPE, none),
            (VK_SPACE, none),
            (VK_P, none),
            (VK_H, none),
            (VK_T, none),
            (VK_F, none),
            (VK_R, none),
            (VK_1, none),
            (VK_2, none),
            (VK_3, none),
            (VK_NUMPAD1, none),
            (VK_NUMPAD2, none),
            (VK_NUMPAD3, none),
            (VK_M, none),
            (VK_HOME, none),
            (VK_END, none),
            (VK_OEM_COMMA, ctrl),
            (VK_C, ctrl_shift),
        ] {
            assert_eq!(resolve(vk, mods, true, false), None);
        }
    }

    #[test]
    fn rejects_unexpected_modifiers_and_unbound_keys() {
        let none = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..none
        };
        let ctrl = Modifiers { ctrl: true, ..none };
        let alt = Modifiers { alt: true, ..none };
        let win = Modifiers { win: true, ..none };

        // Bare C, Ctrl+C, Alt+P, Shift+P, Win+P, Ctrl+Shift+Comma all ignored.
        assert_eq!(resolve(VK_C, none, false, false), None);
        assert_eq!(resolve(VK_C, ctrl, false, false), None);
        assert_eq!(resolve(VK_P, shift, false, false), None);
        assert_eq!(resolve(VK_P, alt, false, false), None);
        assert_eq!(resolve(VK_P, win, false, false), None);
        assert_eq!(resolve(VK_DOWN, win, false, false), None);
        assert_eq!(
            resolve(
                VK_OEM_COMMA,
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..none
                },
                false,
                false
            ),
            None
        );
        // AltGr (Ctrl+Alt) and Win-key chords never fire Vigil shortcuts.
        let alt_gr = Modifiers {
            ctrl: true,
            alt: true,
            ..none
        };
        let ctrl_shift_alt = Modifiers {
            ctrl: true,
            shift: true,
            alt: true,
            ..none
        };
        let ctrl_win = Modifiers {
            ctrl: true,
            win: true,
            ..none
        };
        let ctrl_shift_win = Modifiers {
            ctrl: true,
            shift: true,
            win: true,
            ..none
        };
        assert_eq!(resolve(VK_OEM_COMMA, alt_gr, false, false), None);
        assert_eq!(resolve(VK_OEM_COMMA, ctrl_win, false, false), None);
        assert_eq!(resolve(VK_C, alt_gr, false, false), None);
        assert_eq!(resolve(VK_C, ctrl_shift_alt, false, false), None);
        assert_eq!(resolve(VK_C, ctrl_shift_win, false, false), None);

        // Windows system chords (Ctrl/Alt/Shift + Esc or Space) pass through,
        // and modified sparkline keys (Ctrl+1, Shift+M, Alt+2, Win+3) do too.
        for vk in [VK_ESCAPE, VK_SPACE, VK_1, VK_2, VK_3, VK_M] {
            for m in [ctrl, shift, alt, win] {
                assert_eq!(resolve(vk, m, false, false), None);
            }
        }
        assert_eq!(resolve(0x41, none, false, false), None);
    }
}
