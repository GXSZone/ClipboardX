//! Single Source of Truth (SSOT) in-panel keyboard action registry, keystroke resolver,
//! context-menu shortcut badges, settings cheat-sheet labels, and footer keycap legends.

use serde::{Deserialize, Serialize};

/// Canonical in-panel keyboard actions shared across GPUI key dispatch, passive-overlay
/// key routing, context-menu shortcut badges, settings cheat-sheets, and footer legends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ShortcutAction {
    PasteOrAutofill,
    PastePlainOrPasswordOnly,
    CopyOnly,
    CopyOnlyAndDismiss,
    QuickPasteIndex(u8),
    PinToScreen,
    ToggleTopPin,
    ToggleFavorite,
    CopyOcrText,
    PasteVaultUsername,
    EditContentOrVault,
    EditAlias,
    MoveToGroup,
    ToggleGroupFilter,
    NewVaultEntry,
    FocusSearch,
    ToggleBatchSelectAll,
    UndoDelete,
    ToggleCompactMode,
    ToggleSpacePreview,
    DeleteItem,
    BackspaceDelete,
    ForceDeleteItem,
    ClearUnprotectedPrompt,
    HideOrClearSearch,
    MovePinnedUp,
    MovePinnedDown,
    ExtendSelectionUp,
    ExtendSelectionDown,
    SelectPrev,
    SelectNext,
    SelectPageUp,
    SelectPageDown,
    SelectFirst,
    SelectLast,
    NextFilterTab,
    PrevFilterTab,
}

/// Declarative SSOT specification row for a fixed (non-indexed) [`ShortcutAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub action: ShortcutAction,
    pub wire_code: u32,
    pub badge_cmd: &'static str,
    pub badge_ctrl: &'static str,
    pub cheatsheet_cmd: &'static str,
    pub cheatsheet_ctrl: &'static str,
    pub yields_to_non_empty_search: bool,
    pub promotes_to_active_input: bool,
}

const fn spec(
    action: ShortcutAction,
    wire_code: u32,
    badges: (&'static str, &'static str),
    cheatsheets: (&'static str, &'static str),
    yields_to_non_empty_search: bool,
    promotes_to_active_input: bool,
) -> ShortcutSpec {
    ShortcutSpec {
        action,
        wire_code,
        badge_cmd: badges.0,
        badge_ctrl: badges.1,
        cheatsheet_cmd: cheatsheets.0,
        cheatsheet_ctrl: cheatsheets.1,
        yields_to_non_empty_search,
        promotes_to_active_input,
    }
}

/// Single authoritative table defining badges, cheat-sheet labels, search-yielding rules,
/// active-input promotion, and atomic ring-buffer wire codes for every fixed [`ShortcutAction`].
pub const SHORTCUT_SPECS: &[ShortcutSpec] = &[
    spec(
        ShortcutAction::PasteOrAutofill,
        1,
        ("↵", "↵"),
        ("Enter", "Enter"),
        false,
        false,
    ),
    spec(
        ShortcutAction::PastePlainOrPasswordOnly,
        2,
        ("⇧↵", "⇧↵"),
        ("Shift+Enter", "Shift+Enter"),
        false,
        false,
    ),
    spec(
        ShortcutAction::CopyOnly,
        3,
        ("⌘C", "^C"),
        ("⌘C", "Ctrl+C"),
        true,
        false,
    ),
    spec(
        ShortcutAction::CopyOnlyAndDismiss,
        4,
        ("⌘↵", "^↵"),
        ("⌘Enter", "Ctrl+Enter"),
        false,
        false,
    ),
    spec(
        ShortcutAction::PinToScreen,
        5,
        ("⌘T", "^T"),
        ("⌘T", "Ctrl+T"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ToggleTopPin,
        6,
        ("⌘P", "^P"),
        ("⌘P", "Ctrl+P"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ToggleFavorite,
        7,
        ("⌘S", "^S"),
        ("⌘S", "Ctrl+S"),
        false,
        false,
    ),
    spec(
        ShortcutAction::CopyOcrText,
        8,
        ("⌘O", "^O"),
        ("⌘O", "^O"),
        false,
        false,
    ),
    spec(
        ShortcutAction::PasteVaultUsername,
        9,
        ("⌘U", "^U"),
        ("⌘U", "^U"),
        false,
        false,
    ),
    spec(
        ShortcutAction::EditContentOrVault,
        10,
        ("⌘E", "^E"),
        ("⌘E", "Ctrl+E"),
        false,
        true,
    ),
    spec(
        ShortcutAction::EditAlias,
        11,
        ("F2", "F2"),
        ("F2", "F2"),
        false,
        true,
    ),
    spec(
        ShortcutAction::MoveToGroup,
        12,
        ("⌘G", "^G"),
        ("⌘G", "Ctrl+G"),
        false,
        true,
    ),
    spec(
        ShortcutAction::ToggleGroupFilter,
        13,
        ("⌘K", "^K"),
        ("⌘K", "Ctrl+K"),
        false,
        true,
    ),
    spec(
        ShortcutAction::NewVaultEntry,
        14,
        ("⌘N", "^N"),
        ("⌘N", "Ctrl+N"),
        false,
        true,
    ),
    spec(
        ShortcutAction::FocusSearch,
        15,
        ("⌘F", "^F"),
        ("⌘F", "Ctrl+F"),
        false,
        true,
    ),
    spec(
        ShortcutAction::ToggleBatchSelectAll,
        16,
        ("⌘A", "^A"),
        ("⌘A", "Ctrl+A"),
        true,
        false,
    ),
    spec(
        ShortcutAction::UndoDelete,
        17,
        ("⌘Z", "^Z"),
        ("⌘Z", "Ctrl+Z"),
        true,
        false,
    ),
    spec(
        ShortcutAction::ToggleCompactMode,
        18,
        ("⌘\\", "^\\"),
        ("⌘\\", "Ctrl+\\"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ToggleSpacePreview,
        19,
        ("Space", "Space"),
        ("Space", "Space"),
        true,
        false,
    ),
    spec(
        ShortcutAction::DeleteItem,
        20,
        ("Del", "Del"),
        ("Del", "Del"),
        true,
        false,
    ),
    spec(
        ShortcutAction::BackspaceDelete,
        21,
        ("Del", "Del"),
        ("Del", "Del"),
        true,
        false,
    ),
    spec(
        ShortcutAction::ForceDeleteItem,
        22,
        ("Del", "Del"),
        ("Del", "Del"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ClearUnprotectedPrompt,
        23,
        ("⌘⇧⌫", "^⇧Del"),
        ("⌘⇧⌫", "^⇧Del"),
        false,
        true,
    ),
    spec(
        ShortcutAction::HideOrClearSearch,
        24,
        ("Esc", "Esc"),
        ("Esc", "Esc"),
        false,
        false,
    ),
    spec(
        ShortcutAction::MovePinnedUp,
        25,
        ("⌘⇧↑", "^⇧↑"),
        ("⌘⇧↑", "^⇧↑"),
        false,
        false,
    ),
    spec(
        ShortcutAction::MovePinnedDown,
        26,
        ("⌘⇧↓", "^⇧↓"),
        ("⌘⇧↓", "^⇧↓"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ExtendSelectionUp,
        27,
        ("⇧↑", "⇧↑"),
        ("⇧↑", "⇧↑"),
        false,
        false,
    ),
    spec(
        ShortcutAction::ExtendSelectionDown,
        28,
        ("⇧↓", "⇧↓"),
        ("⇧↓", "⇧↓"),
        false,
        false,
    ),
    spec(
        ShortcutAction::SelectPrev,
        29,
        ("↑", "↑"),
        ("↑", "↑"),
        false,
        false,
    ),
    spec(
        ShortcutAction::SelectNext,
        30,
        ("↓", "↓"),
        ("↓", "↓"),
        false,
        false,
    ),
    spec(
        ShortcutAction::SelectPageUp,
        31,
        ("PgUp", "PgUp"),
        ("PgUp", "PgUp"),
        false,
        false,
    ),
    spec(
        ShortcutAction::SelectPageDown,
        32,
        ("PgDn", "PgDn"),
        ("PgDn", "PgDn"),
        false,
        false,
    ),
    spec(
        ShortcutAction::SelectFirst,
        33,
        ("Home", "Home"),
        ("Home", "Home"),
        true,
        false,
    ),
    spec(
        ShortcutAction::SelectLast,
        34,
        ("End", "End"),
        ("End", "End"),
        true,
        false,
    ),
    spec(
        ShortcutAction::NextFilterTab,
        35,
        ("Tab", "Tab"),
        ("Tab", "Tab"),
        false,
        false,
    ),
    spec(
        ShortcutAction::PrevFilterTab,
        36,
        ("⇧Tab", "⇧Tab"),
        ("Shift+Tab", "Shift+Tab"),
        false,
        false,
    ),
];

const QUICK_PASTE_BADGES_CMD: [&str; 9] = ["⌘1", "⌘2", "⌘3", "⌘4", "⌘5", "⌘6", "⌘7", "⌘8", "⌘9"];
const QUICK_PASTE_BADGES_CTRL: [&str; 9] = ["^1", "^2", "^3", "^4", "^5", "^6", "^7", "^8", "^9"];

const fn find_shortcut_spec(action: ShortcutAction) -> Option<&'static ShortcutSpec> {
    let mut i = 0;
    while i < SHORTCUT_SPECS.len() {
        let entry = &SHORTCUT_SPECS[i];
        if shortcut_action_eq(entry.action, action) {
            return Some(entry);
        }
        i += 1;
    }
    None
}

const fn find_shortcut_by_wire_code(code: u32) -> Option<ShortcutAction> {
    let mut i = 0;
    while i < SHORTCUT_SPECS.len() {
        if SHORTCUT_SPECS[i].wire_code == code {
            return Some(SHORTCUT_SPECS[i].action);
        }
        i += 1;
    }
    None
}

const fn shortcut_action_eq(a: ShortcutAction, b: ShortcutAction) -> bool {
    match (a, b) {
        (ShortcutAction::PasteOrAutofill, ShortcutAction::PasteOrAutofill)
        | (ShortcutAction::PastePlainOrPasswordOnly, ShortcutAction::PastePlainOrPasswordOnly)
        | (ShortcutAction::CopyOnly, ShortcutAction::CopyOnly)
        | (ShortcutAction::CopyOnlyAndDismiss, ShortcutAction::CopyOnlyAndDismiss)
        | (ShortcutAction::PinToScreen, ShortcutAction::PinToScreen)
        | (ShortcutAction::ToggleTopPin, ShortcutAction::ToggleTopPin)
        | (ShortcutAction::ToggleFavorite, ShortcutAction::ToggleFavorite)
        | (ShortcutAction::CopyOcrText, ShortcutAction::CopyOcrText)
        | (ShortcutAction::PasteVaultUsername, ShortcutAction::PasteVaultUsername)
        | (ShortcutAction::EditContentOrVault, ShortcutAction::EditContentOrVault)
        | (ShortcutAction::EditAlias, ShortcutAction::EditAlias)
        | (ShortcutAction::MoveToGroup, ShortcutAction::MoveToGroup)
        | (ShortcutAction::ToggleGroupFilter, ShortcutAction::ToggleGroupFilter)
        | (ShortcutAction::NewVaultEntry, ShortcutAction::NewVaultEntry)
        | (ShortcutAction::FocusSearch, ShortcutAction::FocusSearch)
        | (ShortcutAction::ToggleBatchSelectAll, ShortcutAction::ToggleBatchSelectAll)
        | (ShortcutAction::UndoDelete, ShortcutAction::UndoDelete)
        | (ShortcutAction::ToggleCompactMode, ShortcutAction::ToggleCompactMode)
        | (ShortcutAction::ToggleSpacePreview, ShortcutAction::ToggleSpacePreview)
        | (ShortcutAction::DeleteItem, ShortcutAction::DeleteItem)
        | (ShortcutAction::BackspaceDelete, ShortcutAction::BackspaceDelete)
        | (ShortcutAction::ForceDeleteItem, ShortcutAction::ForceDeleteItem)
        | (ShortcutAction::ClearUnprotectedPrompt, ShortcutAction::ClearUnprotectedPrompt)
        | (ShortcutAction::HideOrClearSearch, ShortcutAction::HideOrClearSearch)
        | (ShortcutAction::MovePinnedUp, ShortcutAction::MovePinnedUp)
        | (ShortcutAction::MovePinnedDown, ShortcutAction::MovePinnedDown)
        | (ShortcutAction::ExtendSelectionUp, ShortcutAction::ExtendSelectionUp)
        | (ShortcutAction::ExtendSelectionDown, ShortcutAction::ExtendSelectionDown)
        | (ShortcutAction::SelectPrev, ShortcutAction::SelectPrev)
        | (ShortcutAction::SelectNext, ShortcutAction::SelectNext)
        | (ShortcutAction::SelectPageUp, ShortcutAction::SelectPageUp)
        | (ShortcutAction::SelectPageDown, ShortcutAction::SelectPageDown)
        | (ShortcutAction::SelectFirst, ShortcutAction::SelectFirst)
        | (ShortcutAction::SelectLast, ShortcutAction::SelectLast)
        | (ShortcutAction::NextFilterTab, ShortcutAction::NextFilterTab)
        | (ShortcutAction::PrevFilterTab, ShortcutAction::PrevFilterTab) => true,
        (ShortcutAction::QuickPasteIndex(x), ShortcutAction::QuickPasteIndex(y)) => x == y,
        _ => false,
    }
}

impl ShortcutAction {
    /// Returns the compact context-menu badge (`"^T"` / `"⌘T"`, `"↵"`, `"F2"`, `"Del"`)
    /// guaranteed to match [`resolve_panel_shortcut`].
    pub const fn menu_badge(self, primary_is_command: bool) -> &'static str {
        if let Self::QuickPasteIndex(n) = self {
            if n >= 1 && n <= 9 {
                let idx = (n - 1) as usize;
                return if primary_is_command {
                    QUICK_PASTE_BADGES_CMD[idx]
                } else {
                    QUICK_PASTE_BADGES_CTRL[idx]
                };
            }
            return "";
        }
        match find_shortcut_spec(self) {
            Some(entry) if primary_is_command => entry.badge_cmd,
            Some(entry) => entry.badge_ctrl,
            None => "",
        }
    }

    /// Returns the human-readable Settings cheat-sheet keycap label for this action.
    pub const fn cheatsheet_label(self, primary_is_command: bool) -> &'static str {
        if let Self::QuickPasteIndex(_) = self {
            return self.menu_badge(primary_is_command);
        }
        match find_shortcut_spec(self) {
            Some(entry) if primary_is_command => entry.cheatsheet_cmd,
            Some(entry) => entry.cheatsheet_ctrl,
            None => "",
        }
    }

    /// Returns `true` when this shortcut must yield to native text-editing keys whenever the
    /// search input is actively focused with a non-empty query.
    pub const fn yields_to_non_empty_focused_search(self) -> bool {
        match find_shortcut_spec(self) {
            Some(entry) => entry.yields_to_non_empty_search,
            None => false,
        }
    }

    /// Returns `true` when executing this action requires promoting the main window from
    /// non-activating passive overlay mode into foreground active-input mode for text/IME editing.
    pub const fn promotes_to_active_input(self) -> bool {
        match find_shortcut_spec(self) {
            Some(entry) => entry.promotes_to_active_input,
            None => false,
        }
    }
}

/// Keystroke routed from a low-level passive-overlay keyboard hook while the floating history
/// panel is visible without stealing external OS foreground activation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PassivePanelKeyEvent {
    /// Dispatches a canonical in-panel navigation or command shortcut.
    Action(ShortcutAction),
    /// Promotes the panel into active-input mode, focuses the search box, and appends `char`.
    TypeToSearch(char),
}

impl PassivePanelKeyEvent {
    const TAG_ACTION: u64 = 1;
    const TAG_QUICK_PASTE: u64 = 2;
    const TAG_TYPE_TO_SEARCH: u64 = 3;

    /// Losslessly encodes `self` into a non-zero `u64` for lock-free atomic ring buffers (`0` is
    /// reserved for empty slots).
    pub const fn to_non_zero_u64(self) -> u64 {
        match self {
            Self::TypeToSearch(ch) => (Self::TAG_TYPE_TO_SEARCH << 32) | (ch as u32 as u64),
            Self::Action(ShortcutAction::QuickPasteIndex(idx)) => {
                (Self::TAG_QUICK_PASTE << 32) | (idx as u64)
            }
            Self::Action(action) => {
                let code = match find_shortcut_spec(action) {
                    Some(entry) => entry.wire_code as u64,
                    None => 0,
                };
                (Self::TAG_ACTION << 32) | code
            }
        }
    }

    /// Decodes a non-zero `u64` produced by [`Self::to_non_zero_u64`].
    pub const fn from_non_zero_u64(raw: u64) -> Option<Self> {
        let tag = raw >> 32;
        let payload = (raw & 0xFFFF_FFFF) as u32;
        match tag {
            Self::TAG_TYPE_TO_SEARCH => match char::from_u32(payload) {
                Some(ch) => Some(Self::TypeToSearch(ch)),
                None => None,
            },
            Self::TAG_QUICK_PASTE => {
                if payload <= u8::MAX as u32 {
                    Some(Self::Action(ShortcutAction::QuickPasteIndex(payload as u8)))
                } else {
                    None
                }
            }
            Self::TAG_ACTION => match find_shortcut_by_wire_code(payload) {
                Some(action) => Some(Self::Action(action)),
                None => None,
            },
            _ => None,
        }
    }
}

fn shifted_us_printable_char(base: char, shift: bool) -> Option<char> {
    if base.is_ascii_alphabetic() {
        return Some(if shift {
            base.to_ascii_uppercase()
        } else {
            base.to_ascii_lowercase()
        });
    }
    Some(match (base, shift) {
        ('0'..='9', false) => base,
        ('1', true) => '!',
        ('2', true) => '@',
        ('3', true) => '#',
        ('4', true) => '$',
        ('5', true) => '%',
        ('6', true) => '^',
        ('7', true) => '&',
        ('8', true) => '*',
        ('9', true) => '(',
        ('0', true) => ')',
        ('-', false) => '-',
        ('-', true) => '_',
        ('=', false) => '=',
        ('=', true) => '+',
        ('[', false) => '[',
        ('[', true) => '{',
        (']', false) => ']',
        (']', true) => '}',
        ('\\', false) => '\\',
        ('\\', true) => '|',
        (';', false) => ';',
        (';', true) => ':',
        ('\'', false) => '\'',
        ('\'', true) => '"',
        (',', false) => ',',
        (',', true) => '<',
        ('.', false) => '.',
        ('.', true) => '>',
        ('/', false) => '/',
        ('/', true) => '?',
        ('`', false) => '`',
        ('`', true) => '~',
        _ => return None,
    })
}

/// Returns `true` when `key` is an in-panel navigation, confirmation, filter-tab, or dismissal
/// control key that must still route cleanly even while the user is finishing releasing a summon
/// hotkey's modifier chord (e.g. `Alt+/` or `Win+V` under `SmartHybrid` mode).
pub fn is_passive_navigation_or_control_key(key: &str) -> bool {
    let k = key.trim();
    k.eq_ignore_ascii_case("up")
        || k.eq_ignore_ascii_case("arrowup")
        || k.eq_ignore_ascii_case("down")
        || k.eq_ignore_ascii_case("arrowdown")
        || k.eq_ignore_ascii_case("pageup")
        || k.eq_ignore_ascii_case("pagedown")
        || k.eq_ignore_ascii_case("home")
        || k.eq_ignore_ascii_case("end")
        || k.eq_ignore_ascii_case("tab")
        || k.eq_ignore_ascii_case("enter")
        || k.eq_ignore_ascii_case("return")
        || k.eq_ignore_ascii_case("escape")
        || k.eq_ignore_ascii_case("esc")
}

/// Classifies a normalized key token observed while the history panel is in non-activating
/// passive-overlay mode into either an in-panel [`ShortcutAction`] or a type-to-search character,
/// stripping unreleased summon-chord residual modifiers (`residual_*`) for panel navigation and
/// control keys so immediate `Down`/`Up`/`Tab` taps never leak to the background window.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit active and unreleased-summon modifier booleans keep domain routing zero-dependency"
)]
pub fn classify_passive_overlay_key_with_residual(
    key: &str,
    primary_modifier: bool,
    shift: bool,
    alt: bool,
    meta: bool,
    residual_primary: bool,
    residual_shift: bool,
    residual_alt: bool,
    residual_meta: bool,
) -> Option<PassivePanelKeyEvent> {
    let has_residual = residual_primary || residual_shift || residual_alt || residual_meta;
    if has_residual && is_passive_navigation_or_control_key(key) {
        return classify_passive_overlay_key(
            key,
            primary_modifier && !residual_primary,
            shift && !residual_shift,
            alt && !residual_alt,
            meta && !residual_meta,
        );
    }
    classify_passive_overlay_key(key, primary_modifier, shift, alt, meta)
}

/// Classifies a normalized key token observed while the history panel is in non-activating
/// passive-overlay mode into either an in-panel [`ShortcutAction`] or a type-to-search character,
/// returning `None` for unrelated system/function keys so they pass through untouched.
pub fn classify_passive_overlay_key(
    key: &str,
    primary_modifier: bool,
    shift: bool,
    alt: bool,
    meta: bool,
) -> Option<PassivePanelKeyEvent> {
    if meta {
        return None;
    }
    if let Some(action) = resolve_panel_shortcut(key, primary_modifier, shift, alt) {
        return Some(PassivePanelKeyEvent::Action(action));
    }
    if primary_modifier || alt {
        return None;
    }
    let trimmed = key.trim();
    if trimmed.len() == 1
        && let Some(raw) = trimmed.chars().next()
        && let Some(ch) = shifted_us_printable_char(raw, shift)
    {
        return Some(PassivePanelKeyEvent::TypeToSearch(ch));
    }
    None
}

/// Combined cheat-sheet keycap label for quick-paste slots `1..=9`.
pub const fn cheatsheet_quick_paste_range_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "⌘1 ~ ⌘9"
    } else {
        "Ctrl+1 ~ 9"
    }
}

/// Combined cheat-sheet keycap label for `Enter` and `Shift+Enter`.
pub const fn cheatsheet_enter_pair_label() -> &'static str {
    "Enter / Shift+Enter"
}

/// Combined cheat-sheet keycap label for top-pin (`Ctrl/Cmd+P`) and favorite (`Ctrl/Cmd+S`).
pub const fn cheatsheet_pin_and_favorite_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "⌘P / ⌘S"
    } else {
        "Ctrl+P / Ctrl+S"
    }
}

/// Combined cheat-sheet keycap label for forward/backward filter-tab cycling (`Tab` / `Shift+Tab`).
pub const fn cheatsheet_filter_tab_cycle_label() -> &'static str {
    "Tab / Shift+Tab"
}

/// Combined cheat-sheet keycap label for content/vault edit (`Ctrl/Cmd+E`) and alias rename (`F2`).
pub const fn cheatsheet_edit_content_and_alias_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "⌘E / F2"
    } else {
        "Ctrl+E / F2"
    }
}

/// Combined cheat-sheet keycap label for group assignment (`Ctrl/Cmd+G`) and group filter (`Ctrl/Cmd+K`).
pub const fn cheatsheet_group_assign_and_filter_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "⌘G / ⌘K"
    } else {
        "Ctrl+G / Ctrl+K"
    }
}

/// Combined cheat-sheet keycap label for delete (`Del`) and undo last delete (`Ctrl/Cmd+Z`).
pub const fn cheatsheet_delete_and_undo_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "Del / ⌘Z"
    } else {
        "Del / Ctrl+Z"
    }
}

/// Combined cheat-sheet keycap label for search focus (`Ctrl/Cmd+F`) and compact toggle (`Ctrl/Cmd+\`).
pub const fn cheatsheet_search_and_compact_label(primary_is_command: bool) -> &'static str {
    if primary_is_command {
        "⌘F / ⌘\\"
    } else {
        "Ctrl+F / Ctrl+\\"
    }
}

/// Resolves an normalized key name and modifier state into its canonical [`ShortcutAction`].
///
/// Modifier discipline:
/// - Single-letter primary chords (`T`, `P`, `S`, `C`, `O`, `U`, `E`, `M`, `G`, `K`, `N`, `F`,
///   `A`, `Z`, `\\`, `1..=9`) strictly require `primary_modifier && !shift && !alt`.
pub fn resolve_panel_shortcut(
    key: &str,
    primary_modifier: bool,
    shift: bool,
    alt: bool,
) -> Option<ShortcutAction> {
    let k = key.trim();
    if k.is_empty() {
        return None;
    }

    if k.eq_ignore_ascii_case("escape") || k.eq_ignore_ascii_case("esc") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::HideOrClearSearch);
    }
    if k.eq_ignore_ascii_case("enter") || k.eq_ignore_ascii_case("return") {
        if primary_modifier && !shift && !alt {
            return Some(ShortcutAction::CopyOnlyAndDismiss);
        }
        if !primary_modifier && !alt {
            return Some(if shift {
                ShortcutAction::PastePlainOrPasswordOnly
            } else {
                ShortcutAction::PasteOrAutofill
            });
        }
        return None;
    }
    if k.eq_ignore_ascii_case("up") || k.eq_ignore_ascii_case("arrowup") {
        if primary_modifier && shift && !alt {
            return Some(ShortcutAction::MovePinnedUp);
        }
        if !primary_modifier && shift && !alt {
            return Some(ShortcutAction::ExtendSelectionUp);
        }
        if !primary_modifier && !shift && !alt {
            return Some(ShortcutAction::SelectPrev);
        }
        return None;
    }
    if k.eq_ignore_ascii_case("down") || k.eq_ignore_ascii_case("arrowdown") {
        if primary_modifier && shift && !alt {
            return Some(ShortcutAction::MovePinnedDown);
        }
        if !primary_modifier && shift && !alt {
            return Some(ShortcutAction::ExtendSelectionDown);
        }
        if !primary_modifier && !shift && !alt {
            return Some(ShortcutAction::SelectNext);
        }
        return None;
    }
    if k.eq_ignore_ascii_case("pageup") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::SelectPageUp);
    }
    if k.eq_ignore_ascii_case("pagedown") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::SelectPageDown);
    }
    if k.eq_ignore_ascii_case("home") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::SelectFirst);
    }
    if k.eq_ignore_ascii_case("end") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::SelectLast);
    }
    if (key == " " || k.eq_ignore_ascii_case("space")) && !primary_modifier && !alt {
        return Some(ShortcutAction::ToggleSpacePreview);
    }
    if k.eq_ignore_ascii_case("f2") {
        return (!primary_modifier && !shift && !alt).then_some(ShortcutAction::EditAlias);
    }
    if k.eq_ignore_ascii_case("tab") {
        if !alt {
            return Some(if shift {
                ShortcutAction::PrevFilterTab
            } else {
                ShortcutAction::NextFilterTab
            });
        }
        return None;
    }
    if k.eq_ignore_ascii_case("delete") {
        if primary_modifier || alt {
            return Some(if shift {
                ShortcutAction::ClearUnprotectedPrompt
            } else {
                ShortcutAction::ForceDeleteItem
            });
        }
        return (!shift).then_some(ShortcutAction::DeleteItem);
    }
    if k.eq_ignore_ascii_case("backspace") {
        if primary_modifier || alt {
            return Some(if shift {
                ShortcutAction::ClearUnprotectedPrompt
            } else {
                ShortcutAction::ForceDeleteItem
            });
        }
        return (!shift).then_some(ShortcutAction::BackspaceDelete);
    }

    if !primary_modifier || shift || alt {
        return None;
    }

    if k.len() == 1
        && let Some(ch) = k.chars().next()
    {
        return match ch.to_ascii_lowercase() {
            '1'..='9' => Some(ShortcutAction::QuickPasteIndex((ch as u8) - b'0')),
            'c' => Some(ShortcutAction::CopyOnly),
            't' => Some(ShortcutAction::PinToScreen),
            'p' => Some(ShortcutAction::ToggleTopPin),
            's' => Some(ShortcutAction::ToggleFavorite),
            'o' => Some(ShortcutAction::CopyOcrText),
            'u' => Some(ShortcutAction::PasteVaultUsername),
            'e' => Some(ShortcutAction::EditContentOrVault),
            'm' => Some(ShortcutAction::EditAlias),
            'g' => Some(ShortcutAction::MoveToGroup),
            'k' => Some(ShortcutAction::ToggleGroupFilter),
            'n' => Some(ShortcutAction::NewVaultEntry),
            'f' => Some(ShortcutAction::FocusSearch),
            'a' => Some(ShortcutAction::ToggleBatchSelectAll),
            'z' => Some(ShortcutAction::UndoDelete),
            '\\' => Some(ShortcutAction::ToggleCompactMode),
            _ => None,
        };
    }
    if k.eq_ignore_ascii_case("backslash") {
        return Some(ShortcutAction::ToggleCompactMode);
    }
    None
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

    fn parse_badge_to_keystroke(badge: &str) -> (&'static str, bool, bool, bool) {
        match badge {
            "↵" => ("enter", false, false, false),
            "⇧↵" => ("enter", false, true, false),
            "^↵" | "⌘↵" => ("enter", true, false, false),
            "F2" => ("f2", false, false, false),
            "Space" => ("space", false, false, false),
            "Del" => ("delete", false, false, false),
            "Esc" => ("escape", false, false, false),
            "↑" => ("up", false, false, false),
            "↓" => ("down", false, false, false),
            "⇧↑" => ("up", false, true, false),
            "⇧↓" => ("down", false, true, false),
            "^⇧↑" | "⌘⇧↑" => ("up", true, true, false),
            "^⇧↓" | "⌘⇧↓" => ("down", true, true, false),
            "PgUp" => ("pageup", false, false, false),
            "PgDn" => ("pagedown", false, false, false),
            "Home" => ("home", false, false, false),
            "End" => ("end", false, false, false),
            "Tab" => ("tab", false, false, false),
            "⇧Tab" => ("tab", false, true, false),
            "^⇧Del" => ("delete", true, true, false),
            "⌘⇧⌫" => ("backspace", true, true, false),
            other => {
                let tail = other
                    .strip_prefix('^')
                    .or_else(|| other.strip_prefix('⌘'))
                    .unwrap_or("");
                let key = match tail {
                    "C" => "c",
                    "T" => "t",
                    "P" => "p",
                    "S" => "s",
                    "O" => "o",
                    "U" => "u",
                    "E" => "e",
                    "G" => "g",
                    "K" => "k",
                    "N" => "n",
                    "F" => "f",
                    "A" => "a",
                    "Z" => "z",
                    "\\" => "\\",
                    "1" => "1",
                    "2" => "2",
                    "3" => "3",
                    "4" => "4",
                    "5" => "5",
                    "6" => "6",
                    "7" => "7",
                    "8" => "8",
                    "9" => "9",
                    _ => "",
                };
                (key, true, false, false)
            }
        }
    }

    #[test]
    fn localized_keycap_adapts_command_modifier_on_macos() {
        assert_eq!(FOOTER_HINTS_DUAL[2].localized_keycap(false), "Ctrl+1~9");
        assert_eq!(FOOTER_HINTS_DUAL[2].localized_keycap(true), "Cmd+1~9");
        assert_eq!(FOOTER_HINTS_DUAL[3].localized_keycap(true), "Cmd+\\");
        assert_eq!(FOOTER_HINTS_DUAL[0].localized_keycap(true), "↵");
    }

    #[test]
    fn counterexample_ctrl_t_maps_to_pin_to_screen_and_never_to_favorite_or_top_pin() {
        assert_eq!(
            resolve_panel_shortcut("t", true, false, false),
            Some(ShortcutAction::PinToScreen)
        );
        assert_eq!(
            resolve_panel_shortcut("p", true, false, false),
            Some(ShortcutAction::ToggleTopPin)
        );
        assert_eq!(
            resolve_panel_shortcut("s", true, false, false),
            Some(ShortcutAction::ToggleFavorite)
        );
        assert_eq!(ShortcutAction::PinToScreen.menu_badge(false), "^T");
        assert_eq!(ShortcutAction::PinToScreen.menu_badge(true), "⌘T");
        assert_eq!(ShortcutAction::ToggleTopPin.menu_badge(false), "^P");
        assert_eq!(ShortcutAction::ToggleTopPin.menu_badge(true), "⌘P");
        assert_eq!(ShortcutAction::ToggleFavorite.menu_badge(false), "^S");
        assert_eq!(ShortcutAction::ToggleFavorite.menu_badge(true), "⌘S");
    }

    #[test]
    fn property_every_menu_badged_action_roundtrips_to_identical_shortcut_action() {
        let all_actions = [
            ShortcutAction::PasteOrAutofill,
            ShortcutAction::PastePlainOrPasswordOnly,
            ShortcutAction::CopyOnly,
            ShortcutAction::CopyOnlyAndDismiss,
            ShortcutAction::QuickPasteIndex(1),
            ShortcutAction::QuickPasteIndex(5),
            ShortcutAction::QuickPasteIndex(9),
            ShortcutAction::PinToScreen,
            ShortcutAction::ToggleTopPin,
            ShortcutAction::ToggleFavorite,
            ShortcutAction::CopyOcrText,
            ShortcutAction::PasteVaultUsername,
            ShortcutAction::EditContentOrVault,
            ShortcutAction::EditAlias,
            ShortcutAction::MoveToGroup,
            ShortcutAction::ToggleGroupFilter,
            ShortcutAction::NewVaultEntry,
            ShortcutAction::FocusSearch,
            ShortcutAction::ToggleBatchSelectAll,
            ShortcutAction::UndoDelete,
            ShortcutAction::ToggleCompactMode,
            ShortcutAction::ToggleSpacePreview,
            ShortcutAction::DeleteItem,
            ShortcutAction::ClearUnprotectedPrompt,
            ShortcutAction::HideOrClearSearch,
            ShortcutAction::MovePinnedUp,
            ShortcutAction::MovePinnedDown,
            ShortcutAction::ExtendSelectionUp,
            ShortcutAction::ExtendSelectionDown,
            ShortcutAction::SelectPrev,
            ShortcutAction::SelectNext,
            ShortcutAction::SelectPageUp,
            ShortcutAction::SelectPageDown,
            ShortcutAction::SelectFirst,
            ShortcutAction::SelectLast,
            ShortcutAction::NextFilterTab,
            ShortcutAction::PrevFilterTab,
        ];

        for is_cmd in [false, true] {
            for action in all_actions {
                let badge = action.menu_badge(is_cmd);
                assert!(!badge.is_empty());
                let (key, primary, shift, alt) = parse_badge_to_keystroke(badge);
                assert_eq!(
                    resolve_panel_shortcut(key, primary, shift, alt),
                    Some(action),
                    "badge `{badge}` (is_cmd={is_cmd}) failed to round-trip back to {action:?}"
                );
            }
        }

        // Reject extra Shift or Alt modifiers on primary-only letter chords.
        for key in [
            "c", "t", "p", "s", "o", "u", "e", "m", "g", "k", "n", "f", "a", "z", "\\", "1", "9",
        ] {
            assert_eq!(resolve_panel_shortcut(key, false, false, false), None);
            assert_eq!(resolve_panel_shortcut(key, true, true, false), None);
            assert_eq!(resolve_panel_shortcut(key, true, false, true), None);
            assert_eq!(resolve_panel_shortcut(key, true, true, true), None);
            assert!(resolve_panel_shortcut(key, true, false, false).is_some());
            assert_eq!(
                resolve_panel_shortcut(&key.to_ascii_uppercase(), true, false, false),
                resolve_panel_shortcut(key, true, false, false)
            );
        }
    }

    #[test]
    fn passive_overlay_classifier_routes_navigation_chords_and_type_to_search_without_swallowing_unrelated_keys()
     {
        assert_eq!(
            classify_passive_overlay_key("down", false, false, false, false),
            Some(PassivePanelKeyEvent::Action(ShortcutAction::SelectNext))
        );
        assert_eq!(
            classify_passive_overlay_key("enter", false, false, false, false),
            Some(PassivePanelKeyEvent::Action(
                ShortcutAction::PasteOrAutofill
            ))
        );
        assert_eq!(
            classify_passive_overlay_key("t", true, false, false, false),
            Some(PassivePanelKeyEvent::Action(ShortcutAction::PinToScreen))
        );
        assert_eq!(
            classify_passive_overlay_key("a", false, false, false, false),
            Some(PassivePanelKeyEvent::TypeToSearch('a'))
        );
        assert_eq!(
            classify_passive_overlay_key("a", false, true, false, false),
            Some(PassivePanelKeyEvent::TypeToSearch('A'))
        );
        assert_eq!(
            classify_passive_overlay_key("3", false, true, false, false),
            Some(PassivePanelKeyEvent::TypeToSearch('#'))
        );
        // Unmapped function keys, Alt combos, and Win/Meta combos pass through untouched.
        assert_eq!(
            classify_passive_overlay_key("f5", false, false, false, false),
            None
        );
        assert_eq!(
            classify_passive_overlay_key("tab", false, false, true, false),
            None
        );
        assert_eq!(
            classify_passive_overlay_key("v", false, false, false, true),
            None
        );
    }

    #[test]
    fn counterexample_tab_and_ctrl_tab_cycle_filter_tabs_while_preserving_alt_and_super_tab() {
        for primary in [false, true] {
            assert_eq!(
                resolve_panel_shortcut("tab", primary, false, false),
                Some(ShortcutAction::NextFilterTab)
            );
            assert_eq!(
                resolve_panel_shortcut("Tab", primary, true, false),
                Some(ShortcutAction::PrevFilterTab)
            );
            assert_eq!(
                classify_passive_overlay_key("Tab", primary, false, false, false),
                Some(PassivePanelKeyEvent::Action(ShortcutAction::NextFilterTab))
            );
            assert_eq!(
                classify_passive_overlay_key("Tab", primary, true, false, false),
                Some(PassivePanelKeyEvent::Action(ShortcutAction::PrevFilterTab))
            );
            // `Alt+Tab` and `Super/Win+Tab` must never be intercepted by the panel.
            assert_eq!(resolve_panel_shortcut("tab", primary, false, true), None);
            assert_eq!(resolve_panel_shortcut("tab", primary, true, true), None);
            assert_eq!(
                classify_passive_overlay_key("tab", primary, false, false, true),
                None
            );
        }
        assert!(!ShortcutAction::NextFilterTab.yields_to_non_empty_focused_search());
        assert!(!ShortcutAction::PrevFilterTab.yields_to_non_empty_focused_search());
        assert!(!ShortcutAction::NextFilterTab.promotes_to_active_input());
        assert!(!ShortcutAction::PrevFilterTab.promotes_to_active_input());
    }

    #[test]
    fn property_filter_tab_cycle_is_bijective_eight_step_ring_with_favorites_one_tab_away() {
        use crate::FilterTab;

        assert_eq!(FilterTab::All.next(), FilterTab::Favorites);
        assert_eq!(FilterTab::Favorites.prev(), FilterTab::All);

        for (expected_idx, &start) in FilterTab::ALL_FULL.iter().enumerate() {
            assert_eq!(start.index(), expected_idx);
            assert_eq!(start.next().prev(), start);
            assert_eq!(start.prev().next(), start);

            let mut cursor = start;
            for step in 0..FilterTab::ALL_FULL.len() {
                if step > 0 {
                    assert_ne!(cursor, start, "premature cycle wrap at step {step}");
                }
                cursor = cursor.next();
            }
            assert_eq!(cursor, start);
        }

        let mut seed: u64 = 0xCB35_7AB5_2026_F117;
        let mut cursor = FilterTab::All;
        let mut net_steps: isize = 0;
        let ring_len = FilterTab::ALL_FULL.len() as isize;
        for _ in 0..512 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            if seed & 1 == 0 {
                cursor = cursor.next();
                net_steps = (net_steps + 1).rem_euclid(ring_len);
            } else {
                cursor = cursor.prev();
                net_steps = (net_steps - 1).rem_euclid(ring_len);
            }
            assert_eq!(cursor, FilterTab::ALL_FULL[net_steps as usize]);
        }
    }

    #[test]
    fn counterexample_cmd_or_ctrl_enter_resolves_to_copy_only_and_dismiss_without_yielding_to_search()
     {
        for key in ["enter", "Enter", "return", "RETURN"] {
            assert_eq!(
                resolve_panel_shortcut(key, true, false, false),
                Some(ShortcutAction::CopyOnlyAndDismiss)
            );
            assert_eq!(
                classify_passive_overlay_key(key, true, false, false, false),
                Some(PassivePanelKeyEvent::Action(
                    ShortcutAction::CopyOnlyAndDismiss
                ))
            );
        }
        assert_eq!(ShortcutAction::CopyOnlyAndDismiss.menu_badge(false), "^↵");
        assert_eq!(ShortcutAction::CopyOnlyAndDismiss.menu_badge(true), "⌘↵");
        assert_eq!(
            ShortcutAction::CopyOnlyAndDismiss.cheatsheet_label(false),
            "Ctrl+Enter"
        );
        assert_eq!(
            ShortcutAction::CopyOnlyAndDismiss.cheatsheet_label(true),
            "⌘Enter"
        );
        // Must execute directly from a focused non-empty search box and never steal OS focus
        // while the window is in passive-overlay mode.
        assert!(!ShortcutAction::CopyOnlyAndDismiss.yields_to_non_empty_focused_search());
        assert!(!ShortcutAction::CopyOnlyAndDismiss.promotes_to_active_input());
        // Ctrl/Cmd+C remains distinct and still yields to non-empty focused search inputs.
        assert!(ShortcutAction::CopyOnly.yields_to_non_empty_focused_search());
    }

    #[test]
    fn property_enter_modifier_matrix_separates_paste_plain_copy_dismiss_and_rejects_extra_mods() {
        for key in ["enter", "return", "ENTER", "Return"] {
            for primary in [false, true] {
                for shift in [false, true] {
                    for alt in [false, true] {
                        let expected = match (primary, shift, alt) {
                            (false, false, false) => Some(ShortcutAction::PasteOrAutofill),
                            (false, true, false) => Some(ShortcutAction::PastePlainOrPasswordOnly),
                            (true, false, false) => Some(ShortcutAction::CopyOnlyAndDismiss),
                            _ => None,
                        };
                        assert_eq!(
                            resolve_panel_shortcut(key, primary, shift, alt),
                            expected,
                            "unexpected Enter mapping for key={key} primary={primary} shift={shift} alt={alt}"
                        );
                        // Meta/Super+Enter must always pass through untouched in passive overlay.
                        assert_eq!(
                            classify_passive_overlay_key(key, primary, shift, alt, true),
                            None
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn property_passive_panel_key_event_u64_codec_is_lossless_bijection() {
        let all_unit_actions = [
            ShortcutAction::PasteOrAutofill,
            ShortcutAction::PastePlainOrPasswordOnly,
            ShortcutAction::CopyOnly,
            ShortcutAction::CopyOnlyAndDismiss,
            ShortcutAction::PinToScreen,
            ShortcutAction::ToggleTopPin,
            ShortcutAction::ToggleFavorite,
            ShortcutAction::CopyOcrText,
            ShortcutAction::PasteVaultUsername,
            ShortcutAction::EditContentOrVault,
            ShortcutAction::EditAlias,
            ShortcutAction::MoveToGroup,
            ShortcutAction::ToggleGroupFilter,
            ShortcutAction::NewVaultEntry,
            ShortcutAction::FocusSearch,
            ShortcutAction::ToggleBatchSelectAll,
            ShortcutAction::UndoDelete,
            ShortcutAction::ToggleCompactMode,
            ShortcutAction::ToggleSpacePreview,
            ShortcutAction::DeleteItem,
            ShortcutAction::BackspaceDelete,
            ShortcutAction::ForceDeleteItem,
            ShortcutAction::ClearUnprotectedPrompt,
            ShortcutAction::HideOrClearSearch,
            ShortcutAction::MovePinnedUp,
            ShortcutAction::MovePinnedDown,
            ShortcutAction::ExtendSelectionUp,
            ShortcutAction::ExtendSelectionDown,
            ShortcutAction::SelectPrev,
            ShortcutAction::SelectNext,
            ShortcutAction::SelectPageUp,
            ShortcutAction::SelectPageDown,
            ShortcutAction::SelectFirst,
            ShortcutAction::SelectLast,
            ShortcutAction::NextFilterTab,
            ShortcutAction::PrevFilterTab,
        ];

        let mut seen_encoded = std::collections::HashSet::new();
        for action in all_unit_actions {
            let ev = PassivePanelKeyEvent::Action(action);
            let encoded = ev.to_non_zero_u64();
            assert_ne!(encoded, 0);
            assert!(seen_encoded.insert(encoded));
            assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(encoded), Some(ev));
        }

        for idx in 0..=9u8 {
            let ev = PassivePanelKeyEvent::Action(ShortcutAction::QuickPasteIndex(idx));
            let encoded = ev.to_non_zero_u64();
            assert_ne!(encoded, 0);
            assert!(seen_encoded.insert(encoded));
            assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(encoded), Some(ev));
        }

        for ch in ['a', 'Z', '0', '/', '中', 'Й', '🚀'] {
            let ev = PassivePanelKeyEvent::TypeToSearch(ch);
            let encoded = ev.to_non_zero_u64();
            assert_ne!(encoded, 0);
            assert!(seen_encoded.insert(encoded));
            assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(encoded), Some(ev));
        }

        // Zero and invalid tags/payloads must decode cleanly to None without panicking.
        assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(0), None);
        assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(u64::MAX), None);
        assert_eq!(PassivePanelKeyEvent::from_non_zero_u64(1u64 << 32), None);
        assert_eq!(
            PassivePanelKeyEvent::from_non_zero_u64((3u64 << 32) | 0xD800),
            None
        );
    }

    #[test]
    fn property_shortcut_specs_table_is_unique_and_complete() {
        let mut seen_actions = std::collections::HashSet::new();
        let mut seen_codes = std::collections::HashSet::new();
        for spec in SHORTCUT_SPECS {
            assert!(
                seen_actions.insert(spec.action),
                "duplicate ShortcutAction in SHORTCUT_SPECS: {:?}",
                spec.action
            );
            assert_ne!(spec.wire_code, 0, "wire_code 0 is reserved");
            assert!(
                seen_codes.insert(spec.wire_code),
                "duplicate wire_code {} in SHORTCUT_SPECS",
                spec.wire_code
            );
            assert!(!spec.badge_cmd.is_empty());
            assert!(!spec.badge_ctrl.is_empty());
            assert!(!spec.cheatsheet_cmd.is_empty());
            assert!(!spec.cheatsheet_ctrl.is_empty());
            assert_eq!(spec.action.menu_badge(true), spec.badge_cmd);
            assert_eq!(spec.action.menu_badge(false), spec.badge_ctrl);
            assert_eq!(spec.action.cheatsheet_label(true), spec.cheatsheet_cmd);
            assert_eq!(spec.action.cheatsheet_label(false), spec.cheatsheet_ctrl);
            assert_eq!(
                spec.action.yields_to_non_empty_focused_search(),
                spec.yields_to_non_empty_search
            );
            assert_eq!(
                spec.action.promotes_to_active_input(),
                spec.promotes_to_active_input
            );
            let encoded = PassivePanelKeyEvent::Action(spec.action).to_non_zero_u64();
            assert_eq!(
                PassivePanelKeyEvent::from_non_zero_u64(encoded),
                Some(PassivePanelKeyEvent::Action(spec.action))
            );
        }
    }
}
