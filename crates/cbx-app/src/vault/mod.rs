//! Account vault UI state, hot/cold credential view contracts, password strength evaluation,
//! and right-pane routing across lock, editor, empty, and detail cards.

mod detail_editor;
mod list_pane;
mod unlock_panel;

use std::rc::Rc;

use cbx_model::{
    VaultEntryDraft, VaultEntryId, VaultRowMeta, VaultSecretDetail, VaultUnlockPolicy,
};
use cbx_platform_bundle::AutofillAction;
use cbx_storage_blob::generate_strong_password;
use cbx_ui_primitives::{ThemePalette, mono_font_family};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, Context, Entity, FontWeight, Subscription, Window, div, px};

use crate::focus_driver::focus_text_input;
use crate::platform_bridge::ui_weight_bold;

use self::detail_editor::{render_editor_card, render_entry_detail_card};
pub use self::list_pane::render_vault_list_row;
use self::unlock_panel::render_locked_card;

/// Local UI state managing vault unlock prompts, inline credential editor,
/// and password masking visibility.
pub struct VaultUiState {
    pub passphrase_input: Entity<InputState>,
    pub title_input: Entity<InputState>,
    pub user_input: Entity<InputState>,
    pub pass_input: Entity<InputState>,
    pub note_input: Entity<InputState>,
    pub editor_open: bool,
    pub editing_id: Option<VaultEntryId>,
    pub editor_auto_submit: bool,
    pub editor_error: Option<String>,
    pub unlock_error: Option<String>,
    pub unlock_key_mismatch: bool,
    pub reveal_password: bool,
    pub reveal_unlock_passphrase: bool,
    pub reveal_editor_password: bool,
    pub confirm_delete_id: Option<VaultEntryId>,
    pub _subscriptions: Vec<Subscription>,
}

impl VaultUiState {
    /// Initializes masked passphrase and credential editor `InputState` entities.
    pub fn new<V: 'static>(
        window: &mut Window,
        cx: &mut Context<'_, V>,
        on_unlock_submit: impl Fn(&mut V, &mut Window, &mut Context<'_, V>) + 'static,
        on_editor_submit: impl Fn(&mut V, &mut Window, &mut Context<'_, V>) + 'static,
    ) -> Self {
        let passphrase_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(crate::t!("vault.passphrase_placeholder").into_owned())
        });
        let title_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::t!("vault.title_label").into_owned())
        });
        let user_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::t!("vault.username_label").into_owned())
        });
        let pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(crate::t!("vault.password_label").into_owned())
        });
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::t!("vault.note_label").into_owned())
        });

        let sub_unlock =
            cx.subscribe_in(&passphrase_input, window, move |view, _st, ev, win, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    on_unlock_submit(view, win, cx);
                }
            });

        let editor_cb = Rc::new(on_editor_submit);
        let mut subs = vec![sub_unlock];
        for field in [&title_input, &user_input, &pass_input, &note_input] {
            let cb = Rc::clone(&editor_cb);
            subs.push(
                cx.subscribe_in(field, window, move |view, _st, ev, win, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        cb(view, win, cx);
                    }
                }),
            );
        }

        Self {
            passphrase_input,
            title_input,
            user_input,
            pass_input,
            note_input,
            editor_open: false,
            editing_id: None,
            editor_auto_submit: true,
            editor_error: None,
            unlock_error: None,
            unlock_key_mismatch: false,
            reveal_password: false,
            reveal_unlock_passphrase: false,
            reveal_editor_password: false,
            confirm_delete_id: None,
            _subscriptions: subs,
        }
    }

    /// Returns whether any vault input field currently has an active IME preedit composition.
    pub fn has_ime_composition(&self, window: &mut Window, cx: &mut App) -> bool {
        for input in [
            &self.passphrase_input,
            &self.title_input,
            &self.user_input,
            &self.pass_input,
            &self.note_input,
        ] {
            if input.update(cx, |s, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(s, window, cx).is_some()
            }) {
                return true;
            }
        }
        false
    }

    /// Resets and opens the inline editor for creating a new vault entry.
    pub fn open_new(&mut self, window: &mut Window, cx: &mut App) {
        self.editor_open = true;
        self.editing_id = None;
        self.editor_auto_submit = true;
        self.editor_error = None;
        self.confirm_delete_id = None;
        self.reveal_editor_password = false;
        self.pass_input
            .update(cx, |s, cx| s.set_masked(true, window, cx));
        self.title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.user_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.pass_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.note_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        focus_text_input(&self.title_input, None, window, cx);
    }

    /// Populates and opens the inline editor from password-free row metadata and an on-demand secret.
    pub fn open_edit(
        &mut self,
        row: &VaultRowMeta,
        secret: &VaultSecretDetail,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.editor_open = true;
        self.editing_id = Some(row.id);
        self.editor_auto_submit = row.auto_submit;
        self.editor_error = None;
        self.confirm_delete_id = None;
        self.reveal_editor_password = false;
        self.pass_input
            .update(cx, |s, cx| s.set_masked(true, window, cx));
        self.title_input
            .update(cx, |s, cx| s.set_value(row.title.clone(), window, cx));
        self.user_input
            .update(cx, |s, cx| s.set_value(row.username.clone(), window, cx));
        self.pass_input
            .update(cx, |s, cx| s.set_value(secret.password.clone(), window, cx));
        self.note_input
            .update(cx, |s, cx| s.set_value(row.note.clone(), window, cx));
        focus_text_input(&self.title_input, None, window, cx);
    }

    /// Toggles password masking on the vault unlock passphrase input.
    pub fn toggle_passphrase_mask(&mut self, window: &mut Window, cx: &mut App) {
        self.reveal_unlock_passphrase = !self.reveal_unlock_passphrase;
        let masked = !self.reveal_unlock_passphrase;
        self.passphrase_input
            .update(cx, |s, cx| s.set_masked(masked, window, cx));
    }

    /// Toggles password masking on the credential editor password input.
    pub fn toggle_editor_pass_mask(&mut self, window: &mut Window, cx: &mut App) {
        self.reveal_editor_password = !self.reveal_editor_password;
        let masked = !self.reveal_editor_password;
        self.pass_input
            .update(cx, |s, cx| s.set_masked(masked, window, cx));
    }

    /// Fills the editor password input with a newly generated 16-character strong password
    /// and reveals it so the user can verify before saving.
    pub fn fill_generated_password(&mut self, window: &mut Window, cx: &mut App) {
        let generated = generate_strong_password(16);
        self.reveal_editor_password = true;
        self.pass_input.update(cx, |s, cx| {
            s.set_masked(false, window, cx);
            s.set_value(generated, window, cx);
        });
    }

    /// Clears every sensitive credential editor field and resets editor/reveal state
    /// whenever the vault locks (manual lock, auto-lock timeout, or settings lock).
    pub fn clear_sensitive_editor(&mut self, window: &mut Window, cx: &mut App) {
        self.editor_open = false;
        self.editing_id = None;
        self.editor_error = None;
        self.reveal_password = false;
        self.reveal_editor_password = false;
        self.confirm_delete_id = None;
        self.title_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.user_input
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.pass_input.update(cx, |s, cx| {
            s.set_value("", window, cx);
            s.set_masked(true, window, cx);
        });
        self.note_input
            .update(cx, |s, cx| s.set_value("", window, cx));
    }

    /// Reads the current inline credential editor form values into a zeroizing draft.
    pub fn read_draft(&self, cx: &App) -> VaultEntryDraft {
        VaultEntryDraft {
            title: self.title_input.read(cx).value().to_string(),
            username: self.user_input.read(cx).value().to_string(),
            password: self.pass_input.read(cx).value().to_string(),
            note: self.note_input.read(cx).value().to_string(),
            auto_submit: self.editor_auto_submit,
        }
    }
}

/// Callback type aliases for vault UI interactions.
pub type VaultWindowCb = Rc<dyn Fn(&mut Window, &mut App)>;
pub type VaultEntryActionCb = Rc<dyn Fn(VaultEntryId, &mut App)>;
pub type VaultEntryEditCb = Rc<dyn Fn(VaultEntryId, &mut Window, &mut App)>;
pub type RowIndexCb = Rc<dyn Fn(usize, &mut App)>;
pub type RowHoverCb = Rc<dyn Fn(usize, bool, &mut App)>;
pub type RowContextMenuCb = Rc<dyn Fn(usize, gpui_kit::Point<gpui_kit::Pixels>, &mut App)>;

/// Callbacks triggered from interactive vault preview, editor, and lock cards.
#[derive(Clone)]
pub struct VaultCallbacks {
    pub on_unlock_passphrase: VaultWindowCb,
    pub on_unlock_trusted: VaultWindowCb,
    pub on_reset_vault: VaultWindowCb,
    pub on_lock: VaultWindowCb,
    pub on_autofill: Rc<dyn Fn(VaultEntryId, AutofillAction)>,
    pub on_toggle_reveal: Rc<dyn Fn(&mut App)>,
    pub on_toggle_entry_submit: VaultEntryActionCb,
    pub on_edit_entry: VaultEntryEditCb,
    pub on_delete_entry: VaultEntryActionCb,
    pub on_save_editor: VaultWindowCb,
    pub on_cancel_editor: Rc<dyn Fn(&mut App)>,
    pub on_toggle_editor_submit: Rc<dyn Fn(&mut App)>,
    pub on_toggle_passphrase_mask: VaultWindowCb,
    pub on_toggle_editor_pass_mask: VaultWindowCb,
    pub on_generate_password: VaultWindowCb,
}

/// Interaction callbacks wired to each rendered vault list row.
pub struct VaultRowActions {
    pub on_activate: RowIndexCb,
    pub on_hover: RowHoverCb,
    pub on_context_menu: RowContextMenuCb,
    pub on_quick_delete: VaultEntryActionCb,
}

/// Bundled password-free metadata and on-demand revealed secret for rendering the right vault pane.
pub struct VaultPaneProps<'a> {
    pub vault_unlocked: bool,
    pub vault_initialized: bool,
    pub has_passphrase: bool,
    pub policy: VaultUnlockPolicy,
    pub supports_trusted_keyring: bool,
    pub selected_entry: Option<&'a VaultRowMeta>,
    pub revealed_password: Option<&'a str>,
    pub editor_password_value: &'a str,
}

/// Deterministic view-mode decision for the right-side vault pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultRightPaneMode {
    Locked,
    Editor,
    Empty,
    Detail,
}

/// Resolves which card the right-side vault pane must render.
///
/// Security invariant: when `vault_unlocked == false`, this always resolves to
/// [`VaultRightPaneMode::Locked`], even if `editor_open` remained `true` across an auto-lock.
pub const fn resolve_vault_right_pane_mode(
    vault_unlocked: bool,
    editor_open: bool,
    has_selected_entry: bool,
) -> VaultRightPaneMode {
    if !vault_unlocked {
        VaultRightPaneMode::Locked
    } else if editor_open {
        VaultRightPaneMode::Editor
    } else if !has_selected_entry {
        VaultRightPaneMode::Empty
    } else {
        VaultRightPaneMode::Detail
    }
}

/// Extracts a 1-to-2 character monogram from a credential title for its identity badge.
pub(crate) fn vault_title_monogram(title: &str) -> String {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return "KY".to_owned();
    }
    let words: Vec<&str> = trimmed.split_whitespace().collect();
    let first = trimmed.chars().next().unwrap_or('K');
    if !first.is_ascii() {
        return first.to_string();
    }
    if words.len() >= 2
        && let (Some(a), Some(b)) = (words[0].chars().next(), words[1].chars().next())
        && a.is_ascii_alphanumeric()
        && b.is_ascii_alphanumeric()
    {
        return format!("{}{}", a.to_ascii_uppercase(), b.to_ascii_uppercase());
    }
    let alnum: Vec<char> = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(2)
        .collect();
    if alnum.is_empty() {
        "KY".to_owned()
    } else {
        alnum.into_iter().map(|c| c.to_ascii_uppercase()).collect()
    }
}

/// Evaluates password strength into `(segments 0..=4, label)` based on length and character diversity.
pub(crate) fn evaluate_password_strength(pw: &str) -> (u8, &'static str) {
    let len = pw.chars().count();
    if len == 0 {
        return (0, "未输入");
    }
    let has_lower = pw.chars().any(|c| c.is_ascii_lowercase());
    let has_upper = pw.chars().any(|c| c.is_ascii_uppercase());
    let has_digit = pw.chars().any(|c| c.is_ascii_digit());
    let has_symbol = pw.chars().any(|c| !c.is_ascii_alphanumeric());
    let classes =
        u8::from(has_lower) + u8::from(has_upper) + u8::from(has_digit) + u8::from(has_symbol);

    let score = if len >= 14 && classes >= 3 {
        4
    } else if len >= 10 && classes >= 3 {
        3
    } else if len >= 8 && classes >= 2 {
        2
    } else {
        1
    };

    let label = match score {
        4 => "高强度",
        3 => "较强",
        2 => "一般",
        _ => "偏弱",
    };
    (score, label)
}

/// Renders the right-side vault surface (lock prompt first when locked, then editor, empty state, or credential detail).
pub fn render_vault_right_pane(
    props: VaultPaneProps<'_>,
    state: &VaultUiState,
    palette: &ThemePalette,
    callbacks: &VaultCallbacks,
) -> AnyElement {
    match resolve_vault_right_pane_mode(
        props.vault_unlocked,
        state.editor_open,
        props.selected_entry.is_some(),
    ) {
        VaultRightPaneMode::Locked => render_locked_card(
            props.vault_initialized,
            props.has_passphrase,
            props.policy,
            props.supports_trusted_keyring,
            state,
            palette,
            callbacks,
        ),
        VaultRightPaneMode::Editor => {
            render_editor_card(state, props.editor_password_value, palette, callbacks)
        }
        VaultRightPaneMode::Empty => div()
            .size_full()
            .rounded(px(12.0))
            .bg(palette.bg_surface)
            .p(px(24.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(
                div()
                    .size(px(40.0))
                    .rounded(px(11.0))
                    .bg(palette.accent_amber_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_family(mono_font_family())
                    .text_size(px(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(palette.accent_amber)
                    .child("KEY"),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .font_weight(ui_weight_bold())
                    .text_color(palette.text_primary)
                    .child(crate::t!("vault.empty_title").into_owned()),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(palette.text_muted)
                    .text_center()
                    .child(crate::t!("vault.empty_hint").into_owned()),
            )
            .into_any_element(),
        VaultRightPaneMode::Detail => {
            if let Some(entry) = props.selected_entry {
                render_entry_detail_card(
                    entry,
                    props.policy,
                    state.reveal_password,
                    props.revealed_password,
                    state.confirm_delete_id == Some(entry.id),
                    palette,
                    callbacks,
                )
            } else {
                render_locked_card(
                    props.vault_initialized,
                    props.has_passphrase,
                    props.policy,
                    props.supports_trusted_keyring,
                    state,
                    palette,
                    callbacks,
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monogram_handles_latin_multiword_and_cjk() {
        assert_eq!(vault_title_monogram("GitHub 个人开发账号"), "GI");
        assert_eq!(vault_title_monogram("Cloud Flare"), "CF");
        assert_eq!(vault_title_monogram("生产数据库"), "生");
        assert_eq!(vault_title_monogram("   "), "KY");
    }

    #[test]
    fn password_strength_ranks_weak_to_strong() {
        assert_eq!(evaluate_password_strength("").0, 0);
        assert_eq!(evaluate_password_strength("12345").0, 1);
        assert_eq!(evaluate_password_strength("Abcd1234").0, 2);
        assert_eq!(evaluate_password_strength("Abcd1234!x").0, 3);
        assert_eq!(evaluate_password_strength("Kp9#vL2m!xR8qW4z").0, 4);
    }

    #[test]
    fn locked_vault_always_takes_precedence_over_open_editor() {
        // Security regression guard: even if `editor_open == true` survived across
        // an auto-lock timeout or settings lock, locked state must render the lock card.
        assert_eq!(
            resolve_vault_right_pane_mode(false, true, true),
            VaultRightPaneMode::Locked
        );
        assert_eq!(
            resolve_vault_right_pane_mode(false, true, false),
            VaultRightPaneMode::Locked
        );
        assert_eq!(
            resolve_vault_right_pane_mode(false, false, true),
            VaultRightPaneMode::Locked
        );

        // Unlocked vault routes cleanly to editor, empty, or detail view.
        assert_eq!(
            resolve_vault_right_pane_mode(true, true, true),
            VaultRightPaneMode::Editor
        );
        assert_eq!(
            resolve_vault_right_pane_mode(true, false, false),
            VaultRightPaneMode::Empty
        );
        assert_eq!(
            resolve_vault_right_pane_mode(true, false, true),
            VaultRightPaneMode::Detail
        );
    }
}
