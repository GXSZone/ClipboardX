mod detail;
mod editor;
mod locked;
mod motion;
mod row;

use std::rc::Rc;

use clipboardx_model::{
    LayoutSpec, ThemeId, VaultEntry, VaultEntryDraft, VaultEntryId, VaultUnlockPolicy,
};
use clipboardx_platform::AutofillAction;
use clipboardx_storage::crypto::generate_strong_password;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Background, BoxShadow, Context, Entity, Focusable, Hsla, Subscription, Window,
    div, point, px,
};
use rust_i18n::t;

use crate::icons::{AppIcon, app_icon, was_blind_drag_consumed};
use crate::theme::glass::{lighten_rgb, with_alpha};
use crate::theme::{GlassTokens, ThemePalette, lerp_hsla, ui_weight_bold, vertical_gradient};

pub use self::row::render_vault_list_row;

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
                .placeholder(t!("vault.passphrase_placeholder").to_string())
        });
        let title_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("vault.title_label").to_string()));
        let user_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("vault.username_email_label").to_string())
        });
        let pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t!("vault.encrypted_password_label").to_string())
        });
        let note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("vault.note_optional").to_string())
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
        let focus = self.title_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    pub fn open_edit(&mut self, entry: &VaultEntry, window: &mut Window, cx: &mut App) {
        self.editor_open = true;
        self.editing_id = Some(entry.id);
        self.editor_auto_submit = entry.auto_submit;
        self.editor_error = None;
        self.confirm_delete_id = None;
        self.reveal_editor_password = false;
        self.pass_input
            .update(cx, |s, cx| s.set_masked(true, window, cx));
        self.title_input
            .update(cx, |s, cx| s.set_value(entry.title.clone(), window, cx));
        self.user_input
            .update(cx, |s, cx| s.set_value(entry.username.clone(), window, cx));
        self.pass_input
            .update(cx, |s, cx| s.set_value(entry.password.clone(), window, cx));
        self.note_input
            .update(cx, |s, cx| s.set_value(entry.note.clone(), window, cx));
        let focus = self.title_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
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
pub type VaultEntryEditCb = Rc<dyn Fn(VaultEntry, &mut Window, &mut App)>;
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
    pub on_autofill: Rc<dyn Fn(VaultEntry, AutofillAction)>,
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

/// Bundled state for rendering the right-side vault pane.
pub struct VaultPaneProps<'a> {
    pub vault_unlocked: bool,
    pub vault_initialized: bool,
    pub has_passphrase: bool,
    pub policy: VaultUnlockPolicy,
    pub supports_trusted_keyring: bool,
    pub selected_entry: Option<&'a VaultEntry>,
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
/// Security invariant: when `vault_unlocked == false`, this MUST always resolve to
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
        VaultRightPaneMode::Locked => locked::render_locked_card(
            props.vault_initialized,
            props.has_passphrase,
            props.policy,
            props.supports_trusted_keyring,
            state,
            palette,
            callbacks,
        ),
        VaultRightPaneMode::Editor => {
            editor::render_editor_card(state, props.editor_password_value, palette, callbacks)
        }
        VaultRightPaneMode::Empty => render_empty_card(palette),
        VaultRightPaneMode::Detail => {
            if let Some(entry) = props.selected_entry {
                detail::render_entry_detail_card(
                    entry,
                    props.policy,
                    state.reveal_password,
                    state.confirm_delete_id == Some(entry.id),
                    palette,
                    callbacks,
                )
            } else {
                locked::render_locked_card(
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

fn render_empty_card(palette: &ThemePalette) -> AnyElement {
    let glass = vault_glass(palette);
    div()
        .size_full()
        .rounded(px(LayoutSpec::RIGHT_SURFACE_RADIUS))
        .bg(glass.island_right_bg)
        .border_1()
        .border_color(glass.island_right_border)
        .shadow(glass.island_card_shadow())
        .p(px(24.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(
            div()
                .size(px(48.0))
                .rounded(px(16.0))
                .bg(glass.accent_soft_bg)
                .border_1()
                .border_color(glass.accent_soft_border)
                .flex()
                .items_center()
                .justify_center()
                .child(app_icon(AppIcon::Lock, 22.0, glass.accent_text)),
        )
        .child(
            div()
                .text_size(px(14.0))
                .line_height(px(19.0))
                .font_weight(ui_weight_bold())
                .text_color(glass.text_strong)
                .child(t!("vault.empty_title").to_string()),
        )
        .child(
            div()
                .max_w(px(260.0))
                .text_size(px(11.0))
                .line_height(px(15.5))
                .text_color(glass.text_muted)
                .text_center()
                .child(t!("vault.empty_hint").to_string()),
        )
        .into_any_element()
}

/// Derives Liquid Glass v2 tokens for vault surfaces directly from `palette`, automatically
/// honoring Apple Green default toggles while following any user custom accent HEX.
pub(crate) fn vault_glass(palette: &ThemePalette) -> GlassTokens {
    let matches_preset_accent = ThemeId::ALL.iter().any(|id| {
        let preset = ThemePalette::from_theme_id(*id);
        (preset.accent_blue.h - palette.accent_blue.h).abs() < 0.005
            && (preset.accent_blue.s - palette.accent_blue.s).abs() < 0.01
            && (preset.accent_blue.l - palette.accent_blue.l).abs() < 0.01
    });
    palette.glass(true, !matches_preset_accent)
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

fn title_color_bucket(title: &str) -> usize {
    title.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    }) % 4
}

/// Picks a deterministic soft badge color pair `(bg, fg)` from the entry title hash.
pub(crate) fn vault_badge_colors(
    title: &str,
    palette: &ThemePalette,
    glass: &GlassTokens,
) -> (Hsla, Hsla) {
    let soft_alpha = if glass.is_dark { 0.22 } else { 0.14 };
    match title_color_bucket(title) {
        0 => (
            with_alpha(palette.accent_amber, soft_alpha),
            palette.accent_amber,
        ),
        1 => (
            with_alpha(palette.accent_blue, soft_alpha),
            palette.accent_blue,
        ),
        2 => (
            with_alpha(palette.accent_purple, soft_alpha),
            palette.accent_purple,
        ),
        _ => (
            with_alpha(palette.accent_green, soft_alpha),
            palette.accent_green,
        ),
    }
}

/// Derives a smooth 180° vertical gradient for the 38×38 detail monogram emblem.
pub(crate) fn vault_badge_gradient(title: &str, palette: &ThemePalette) -> Background {
    let base = match title_color_bucket(title) {
        0 => palette.accent_amber,
        1 => palette.accent_blue,
        2 => palette.accent_purple,
        _ => palette.accent_green,
    };
    vertical_gradient(lighten_rgb(base, 0.22), base)
}

/// Evaluates password strength into `(segments 0..=4, semantic_tier_key)` based on length
/// and character class diversity.
pub(crate) fn evaluate_password_strength(pw: &str) -> (u8, &'static str) {
    let len = pw.chars().count();
    if len == 0 {
        return (0, "empty");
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

    let tier = match score {
        4 => "strong",
        3 => "good",
        2 => "medium",
        _ => "weak",
    };
    (score, tier)
}

/// Renders a spring-animated Apple Liquid Glass `32×18` pill toggle (`progress` in `0.0..=1.0`).
///
/// Smoothly cross-fades the track between off/on colors and glides the circular knob with subtle
/// mid-flight horizontal elasticity matching macOS Liquid Glass toggles.
pub(crate) fn liquid_toggle_animated(progress: f32, glass: &GlassTokens) -> AnyElement {
    let p = progress.clamp(0.0, 1.0);
    let off_style = glass.liquid_toggle_style(false);
    let on_style = glass.liquid_toggle_style(true);
    let track_bg = lerp_hsla(off_style.track_bg, on_style.track_bg, p);
    let mid_flight = (4.0 * p * (1.0 - p)).clamp(0.0, 1.0);
    let stretch_w = 2.0 * mid_flight;
    let knob_w = on_style.knob_size_px + stretch_w;
    let travel = (on_style.width_px - 2.0 * on_style.padding_px - knob_w).max(0.0);
    let knob_left = on_style.padding_px + travel * p;

    let knob_shadow = vec![BoxShadow {
        color: gpui_kit::hsla(0.0, 0.0, 0.0, if glass.is_dark { 0.35 } else { 0.16 }),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: false,
    }];
    div()
        .relative()
        .w(px(on_style.width_px))
        .h(px(on_style.height_px))
        .rounded(px(999.0))
        .bg(track_bg)
        .flex_shrink_0()
        .child(
            div()
                .absolute()
                .top(px(on_style.padding_px))
                .left(px(knob_left))
                .w(px(knob_w))
                .h(px(on_style.knob_size_px))
                .rounded(px(999.0))
                .bg(on_style.knob_bg)
                .shadow(knob_shadow),
        )
        .into_any_element()
}

/// Returns a subtly brightened hover gradient for 3D blue primary CTA pills.
pub(crate) fn primary_cta_hover_bg(glass: &GlassTokens) -> Background {
    vertical_gradient(
        lighten_rgb(glass.cta_grad_top, 0.08),
        lighten_rgb(glass.cta_grad_bottom, 0.06),
    )
}

/// Renders an inline `r=999` soft gray glass capsule button (`Fill User`, `Fill Pass`).
pub(crate) fn capsule_pill(
    id: &'static str,
    label: String,
    glass: &GlassTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    capsule_pill_toggle(id, label, false, glass, on_click)
}

/// Renders an inline `r=999` glass capsule button supporting an active/revealed soft-accent state
/// plus tactile hover and active press feedback (used for password reveal/hide & fill actions).
pub(crate) fn capsule_pill_toggle(
    id: &'static str,
    label: String,
    active_tint: bool,
    glass: &GlassTokens,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let idle_bg = if active_tint {
        glass.accent_soft_bg
    } else {
        glass.close_btn_bg
    };
    let hover_bg = if active_tint {
        glass.accent_soft_border
    } else {
        glass.close_btn_hover_bg
    };
    let fg = if active_tint {
        glass.accent_text
    } else {
        glass.text_body
    };
    div()
        .id(id)
        .cursor_pointer()
        .flex_shrink_0()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(999.0))
        .bg(idle_bg)
        .hover(move |s| s.bg(hover_bg))
        .active(|s| s.opacity(0.76))
        .text_size(px(10.0))
        .line_height(px(13.5))
        .font_weight(ui_weight_bold())
        .text_color(fg)
        .on_click(move |_, window, cx| {
            if !was_blind_drag_consumed() {
                on_click(window, cx);
            }
        })
        .child(label)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_model::AppConfig;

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

        assert!(editor::localized_password_strength_summary(0, 0).is_none());
        let strong = editor::localized_password_strength_summary(4, 16);
        assert!(strong.as_deref().is_some_and(|s| s.contains("16")));
    }

    #[test]
    fn locked_vault_always_takes_precedence_over_open_editor() {
        // Security regression guard (P0): even if `editor_open == true` survived across
        // an auto-lock timeout or settings lock, locked state MUST render the lock card.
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

        // Unlocked vault routes cleanly to editor / empty / detail.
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

    #[test]
    fn trusted_unlock_button_respects_runtime_capability_probe_and_mismatch_guard() {
        assert!(locked::should_show_trusted_unlock_button(
            false,
            false,
            VaultUnlockPolicy::PromptWithTimeout,
            true,
            false
        ));
        assert!(locked::should_show_trusted_unlock_button(
            true,
            true,
            VaultUnlockPolicy::TrustedDeviceNoPrompt,
            true,
            false
        ));
        // Capability probe false (e.g. ad-hoc macOS or headless Linux without Secret Service)
        // MUST suppress trusted keyring unlock CTA (LESSONS #4/#5).
        assert!(!locked::should_show_trusted_unlock_button(
            true,
            true,
            VaultUnlockPolicy::TrustedDeviceNoPrompt,
            false,
            false
        ));
        // Key mismatch MUST suppress trusted unlock so reset CTA takes over cleanly.
        assert!(!locked::should_show_trusted_unlock_button(
            true,
            true,
            VaultUnlockPolicy::TrustedDeviceNoPrompt,
            true,
            true
        ));
    }

    #[test]
    fn vault_glass_derives_apple_green_toggle_for_presets_and_follows_custom_accent() {
        let light = ThemePalette::from_theme_id(ThemeId::MinimalLight);
        let preset_glass = vault_glass(&light);
        let green_rgba: gpui_kit::Rgba = preset_glass.toggle_on_bg.into();
        assert!(green_rgba.g > 0.70 && green_rgba.r < 0.30);

        let cfg = AppConfig {
            theme_mode: clipboardx_model::ThemeMode::AlwaysLight,
            custom_accent_hex: Some("#AF52DE".to_owned()),
            ..AppConfig::default()
        };
        let custom_palette =
            ThemePalette::resolve_for_config(&cfg, gpui_kit::WindowAppearance::Light);
        let custom_glass = vault_glass(&custom_palette);
        assert_eq!(custom_glass.toggle_on_bg, custom_palette.accent_blue);
    }
}
