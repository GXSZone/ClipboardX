//! Global quick-paste hotkey prefix contract for out-of-panel `1..=9` history pasting.
//!
//! Disabled by default so ClipboardX registers zero extra global shortcuts until a user
//! explicitly opts in.

use serde::{Deserialize, Serialize};

use crate::ForegroundWindowToken;

/// First valid 1-based slot index for global quick-paste shortcuts.
pub const QUICK_PASTE_SLOT_MIN: u8 = 1;

/// Last valid 1-based slot index for global quick-paste shortcuts.
pub const QUICK_PASTE_SLOT_MAX: u8 = 9;

/// Total number of quick-paste slots (`1..=9`).
pub const QUICK_PASTE_SLOT_COUNT: usize = 9;

/// Returns `true` when `slot` is within the supported `1..=9` range.
pub const fn is_valid_quick_paste_slot(slot: u8) -> bool {
    slot >= QUICK_PASTE_SLOT_MIN && slot <= QUICK_PASTE_SLOT_MAX
}

/// Parses a decimal slot number string (`"1"`..=`"9"`) into a validated 1-based slot index.
pub fn parse_quick_paste_slot(raw: &str) -> Option<u8> {
    let trimmed = raw.trim();
    if trimmed.len() != 1 {
        return None;
    }
    let digit = trimmed.as_bytes()[0];
    if digit.is_ascii_digit() {
        let slot = digit - b'0';
        is_valid_quick_paste_slot(slot).then_some(slot)
    } else {
        None
    }
}

/// Modifier prefix used to register out-of-panel global quick-paste hotkeys (`<prefix>+1..9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickPasteHotkeyPrefix {
    /// Disabled (default): registers zero quick-paste global hotkeys.
    #[default]
    Disabled,
    /// `Ctrl+Alt+1..9` (`⌃⌥1..9` on macOS).
    CtrlAlt,
    /// `Alt+1..9` (`⌥1..9` on macOS).
    Alt,
    /// `Ctrl+Shift+1..9` (`⌃⇧1..9` on macOS).
    CtrlShift,
    /// `Ctrl+1..9` (`⌃1..9` on macOS); high conflict risk with browser/editor tab switching.
    Ctrl,
}

impl QuickPasteHotkeyPrefix {
    /// Ordered list of all selectable options for Settings UI segmented tracks.
    pub const ALL: &'static [Self] = &[
        Self::Disabled,
        Self::CtrlAlt,
        Self::Alt,
        Self::CtrlShift,
        Self::Ctrl,
    ];

    /// Returns `true` when global `1..=9` quick-paste registration is enabled.
    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Disabled)
    }

    /// Returns the canonical hotkey modifier prefix string accepted by the shared keymap parser.
    pub const fn as_hotkey_prefix(self) -> Option<&'static str> {
        match self {
            Self::Disabled => None,
            Self::CtrlAlt => Some("Ctrl+Alt"),
            Self::Alt => Some("Alt"),
            Self::CtrlShift => Some("Ctrl+Shift"),
            Self::Ctrl => Some("Ctrl"),
        }
    }

    /// Returns `true` when this modifier prefix commonly collides with browser or editor shortcuts.
    pub const fn is_high_conflict(self) -> bool {
        matches!(self, Self::Ctrl)
    }

    /// Formats the compact UI segment label according to platform modifier conventions.
    ///
    /// Returns `None` for [`Self::Disabled`] so callers render their localized "Off" label.
    pub const fn display_label(self, primary_modifier_is_command: bool) -> Option<&'static str> {
        match (self, primary_modifier_is_command) {
            (Self::Disabled, _) => None,
            (Self::CtrlAlt, true) => Some("⌃⌥"),
            (Self::CtrlAlt, false) => Some("Ctrl+Alt"),
            (Self::Alt, true) => Some("⌥"),
            (Self::Alt, false) => Some("Alt"),
            (Self::CtrlShift, true) => Some("⌃⇧"),
            (Self::CtrlShift, false) => Some("Ctrl+Shift"),
            (Self::Ctrl, true) => Some("⌃"),
            (Self::Ctrl, false) => Some("Ctrl"),
        }
    }

    /// Formats an example shortcut range string (e.g. `Ctrl+Alt+1~9` or `⌃⌥1~9`) for hints.
    pub const fn example_chord_range(
        self,
        primary_modifier_is_command: bool,
    ) -> Option<&'static str> {
        match (self, primary_modifier_is_command) {
            (Self::Disabled, _) => None,
            (Self::CtrlAlt, true) => Some("⌃⌥1~9"),
            (Self::CtrlAlt, false) => Some("Ctrl+Alt+1~9"),
            (Self::Alt, true) => Some("⌥1~9"),
            (Self::Alt, false) => Some("Alt+1~9"),
            (Self::CtrlShift, true) => Some("⌃⇧1~9"),
            (Self::CtrlShift, false) => Some("Ctrl+Shift+1~9"),
            (Self::Ctrl, true) => Some("⌃1~9"),
            (Self::Ctrl, false) => Some("Ctrl+1~9"),
        }
    }

    /// Builds the canonical hotkey specification for a single 1-based `slot` (`1..=9`).
    pub fn slot_hotkey_spec(self, slot: u8) -> Option<String> {
        if !is_valid_quick_paste_slot(slot) {
            return None;
        }
        let prefix = self.as_hotkey_prefix()?;
        Some(format!("{prefix}+{slot}"))
    }

    /// Expands this prefix into ordered `(slot, spec)` pairs (`1..=9`), or an empty vector when disabled.
    pub fn expand_slot_specs(self) -> Vec<(u8, String)> {
        let Some(prefix) = self.as_hotkey_prefix() else {
            return Vec::new();
        };
        (QUICK_PASTE_SLOT_MIN..=QUICK_PASTE_SLOT_MAX)
            .map(|slot| (slot, format!("{prefix}+{slot}")))
            .collect()
    }
}

/// Optional target window/app context supplied when the GUI panel was open and just dismissed.
#[derive(Debug, Clone, Default)]
pub struct QuickPasteTargetOverride {
    pub window: Option<ForegroundWindowToken>,
    pub app_name: Option<String>,
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_prefix_expansion_and_slot_validation_invariants() {
        for &prefix in QuickPasteHotkeyPrefix::ALL {
            let expanded = prefix.expand_slot_specs();
            if prefix.is_enabled() {
                assert_eq!(expanded.len(), QUICK_PASTE_SLOT_COUNT);
                for (idx, (slot, spec)) in expanded.iter().enumerate() {
                    let expected_slot = u8::try_from(idx + 1).unwrap_or(0);
                    assert_eq!(*slot, expected_slot);
                    assert_eq!(
                        prefix.slot_hotkey_spec(*slot).as_deref(),
                        Some(spec.as_str())
                    );
                    assert!(spec.ends_with(&format!("+{expected_slot}")));
                }
                assert!(prefix.display_label(false).is_some());
                assert!(prefix.display_label(true).is_some());
                assert!(prefix.example_chord_range(false).is_some());
                assert!(prefix.example_chord_range(true).is_some());
            } else {
                assert!(expanded.is_empty());
                assert!(prefix.display_label(false).is_none());
                assert!(prefix.display_label(true).is_none());
                assert!(prefix.example_chord_range(false).is_none());
                assert!(prefix.example_chord_range(true).is_none());
            }

            for slot in 0u8..=255 {
                let spec = prefix.slot_hotkey_spec(slot);
                let should_exist = prefix.is_enabled() && is_valid_quick_paste_slot(slot);
                assert_eq!(spec.is_some(), should_exist);
            }

            #[derive(Serialize, Deserialize)]
            struct Wrapper {
                prefix: QuickPasteHotkeyPrefix,
            }
            let encoded = toml::to_string(&Wrapper { prefix }).unwrap_or_default();
            let decoded: Wrapper = toml::from_str(&encoded).unwrap_or(Wrapper {
                prefix: QuickPasteHotkeyPrefix::Disabled,
            });
            assert_eq!(decoded.prefix, prefix);
        }
    }

    #[test]
    fn property_parse_quick_paste_slot_accepts_only_canonical_digits_1_to_9() {
        for slot in 1u8..=9 {
            let text = slot.to_string();
            assert_eq!(parse_quick_paste_slot(&text), Some(slot));
            assert_eq!(parse_quick_paste_slot(&format!("  {text}\t")), Some(slot));
        }
        for invalid in [
            "", "0", "10", "01", "-1", "+1", "99", "a", "1a", " 0 ", "12",
        ] {
            assert_eq!(parse_quick_paste_slot(invalid), None);
        }
    }

    #[test]
    fn counterexample_disabled_default_and_out_of_range_slots_are_rejected() {
        assert_eq!(
            QuickPasteHotkeyPrefix::default(),
            QuickPasteHotkeyPrefix::Disabled
        );
        assert!(!QuickPasteHotkeyPrefix::Disabled.is_enabled());
        assert!(
            QuickPasteHotkeyPrefix::Disabled
                .expand_slot_specs()
                .is_empty()
        );
        assert_eq!(QuickPasteHotkeyPrefix::CtrlAlt.slot_hotkey_spec(0), None);
        assert_eq!(QuickPasteHotkeyPrefix::CtrlAlt.slot_hotkey_spec(10), None);
        assert_eq!(QuickPasteHotkeyPrefix::CtrlAlt.slot_hotkey_spec(255), None);
        assert!(QuickPasteHotkeyPrefix::Ctrl.is_high_conflict());
        assert!(!QuickPasteHotkeyPrefix::CtrlAlt.is_high_conflict());
        assert!(!QuickPasteHotkeyPrefix::Alt.is_high_conflict());
        assert!(!QuickPasteHotkeyPrefix::CtrlShift.is_high_conflict());
        assert!(!QuickPasteHotkeyPrefix::Disabled.is_high_conflict());
    }
}
