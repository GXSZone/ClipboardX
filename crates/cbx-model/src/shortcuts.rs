//! In-panel keyboard action enumeration and footer keycap legend specifications.

use serde::{Deserialize, Serialize};

/// In-panel keyboard actions driving both GPUI key bindings and footer shortcut legends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShortcutAction {
    PasteOrAutofill,
    PastePlainOrPasswordOnly,
    QuickPasteIndex(u8),
    ToggleFavorite,
    MoveToGroup,
    EditAlias,
    NewVaultEntry,
    ToggleCompactMode,
    DeleteItem,
    HideOrClearSearch,
    SelectPrev,
    SelectNext,
}

/// Footer shortcut legend entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FooterHintSpec {
    pub keycap: &'static str,
    pub label_i18n_key: &'static str,
}

impl FooterHintSpec {
    /// Adapts `Ctrl` modifier labels to `Cmd` when `primary_modifier_is_command` is active.
    pub fn localized_keycap(self, primary_modifier_is_command: bool) -> &'static str {
        if !primary_modifier_is_command {
            return self.keycap;
        }
        match self.keycap {
            "Ctrl+1~9" => "Cmd+1~9",
            "Ctrl+\\" => "Cmd+\\",
            other => other,
        }
    }
}

/// Footer shortcut hints displayed in the full dual-pane workspace.
pub const FOOTER_HINTS_DUAL: &[FooterHintSpec] = &[
    FooterHintSpec {
        keycap: "↵",
        label_i18n_key: "footer.paste",
    },
    FooterHintSpec {
        keycap: "⇧↵",
        label_i18n_key: "footer.paste_plain",
    },
    FooterHintSpec {
        keycap: "Ctrl+1~9",
        label_i18n_key: "footer.quick_paste",
    },
    FooterHintSpec {
        keycap: "Ctrl+\\",
        label_i18n_key: "footer.toggle_compact",
    },
    FooterHintSpec {
        keycap: "Esc",
        label_i18n_key: "footer.hide",
    },
];

/// Footer shortcut hints displayed in the compact single-column panel.
pub const FOOTER_HINTS_SLIM: &[FooterHintSpec] = &[
    FooterHintSpec {
        keycap: "↵",
        label_i18n_key: "footer.paste",
    },
    FooterHintSpec {
        keycap: "⇧↵",
        label_i18n_key: "footer.paste_plain",
    },
    FooterHintSpec {
        keycap: "Ctrl+\\",
        label_i18n_key: "footer.expand",
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localized_keycap_adapts_command_modifier_on_macos() {
        assert_eq!(FOOTER_HINTS_DUAL[2].localized_keycap(false), "Ctrl+1~9");
        assert_eq!(FOOTER_HINTS_DUAL[2].localized_keycap(true), "Cmd+1~9");
        assert_eq!(FOOTER_HINTS_DUAL[3].localized_keycap(true), "Cmd+\\");
        assert_eq!(FOOTER_HINTS_DUAL[0].localized_keycap(true), "↵");
    }
}
