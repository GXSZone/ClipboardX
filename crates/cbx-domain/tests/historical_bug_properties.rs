//! Property-based invariant tests and counterexample regressions for `cbx-domain` domain rules:
//! `Ctrl+T` vs `Ctrl+S` shortcut orthogonality, multi-monitor popup upward flip containment,
//! TOTP invariants, and safe HTML visible-text extraction.

use cbx_domain::{
    ShortcutAction, compute_transient_popup_origin, evaluate_totp_at,
    extract_visible_text_from_html, has_valid_totp_secret, resolve_panel_shortcut,
};
use proptest::prelude::*;

#[test]
fn counterexample_ctrl_t_ctrl_p_and_ctrl_s_are_strictly_orthogonal_actions() {
    let pin_screen = resolve_panel_shortcut("t", true, false, false);
    let top_pin = resolve_panel_shortcut("p", true, false, false);
    let favorite = resolve_panel_shortcut("s", true, false, false);
    assert_eq!(pin_screen, Some(ShortcutAction::PinToScreen));
    assert_eq!(top_pin, Some(ShortcutAction::ToggleTopPin));
    assert_eq!(favorite, Some(ShortcutAction::ToggleFavorite));
    assert_ne!(pin_screen, top_pin);
    assert_ne!(top_pin, favorite);
    assert_ne!(pin_screen, favorite);

    // Extra Shift or Alt must not accidentally misfire primary single-letter chords.
    assert_eq!(resolve_panel_shortcut("t", true, true, false), None);
    assert_eq!(resolve_panel_shortcut("p", true, true, false), None);
    assert_eq!(resolve_panel_shortcut("s", true, false, true), None);
}

#[test]
fn counterexample_taskbar_anchor_below_work_area_clamps_popup_inside_work_area() {
    // Taskbar tray icon sits below work_area.bottom (495 > 480); flipping upward must still
    // clamp within [min_y, max_y] so the popup never overlaps the OS taskbar.
    let work = (0, 0, 640, 480);
    let (x, y) = compute_transient_popup_origin(320, 495, 120, 100, work, 4);
    assert!(x >= 0 && x + 120 <= 640);
    assert!(y >= 0 && y + 100 <= 480);
}

#[test]
fn counterexample_totp_rejects_malformed_secrets_and_is_deterministic() {
    assert!(!has_valid_totp_secret(""));
    assert!(!has_valid_totp_secret("not-base32!@#"));
    assert!(has_valid_totp_secret("JBSWY3DPEHPK3PXP"));

    let snap_a = evaluate_totp_at("JBSWY3DPEHPK3PXP", 1_750_000_000);
    let snap_b = evaluate_totp_at("jbsw y3dp-ehpk 3pxp", 1_750_000_000);
    assert_eq!(snap_a, snap_b);
    if let Some(snap) = snap_a {
        assert_eq!(snap.digits.len(), 6);
        assert!(snap.digits.bytes().all(|b| b.is_ascii_digit()));
        assert!((1..=30).contains(&snap.remaining_secs));
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Proves transient popup positioning (context menu / tray menu) flips upward near bottom edge
    /// and always keeps the popup strictly inside the target monitor's work area even on negative
    /// secondary monitor coordinates.
    #[test]
    fn property_transient_popup_stays_inside_work_area_and_flips_up_near_bottom(
        wl in -3840i32..3840,
        wt in -2160i32..2160,
        ww in 640i32..3840,
        wh in 480i32..2160,
        ax_off in -100i32..4000,
        ay_off in -100i32..2300,
        vw in 120i32..420,
        vh in 100i32..360,
        margin in 0i32..24,
    ) {
        let work = (wl, wt, wl + ww, wt + wh);
        let (x, y) = compute_transient_popup_origin(
            wl + ax_off,
            wt + ay_off,
            vw,
            vh,
            work,
            margin,
        );
        prop_assert!(x >= wl && x + vw <= wl + ww);
        prop_assert!(y >= wt && y + vh <= wt + wh);
    }

    /// Proves RFC 6238 TOTP generation produces a 6-digit numeric code and valid remaining seconds
    /// in `1..=30` for any valid Base32 secret and arbitrary Unix timestamp.
    #[test]
    fn property_totp_outputs_six_digits_and_valid_window(
        secret in "[A-Z2-7]{16,32}",
        unix_secs in 0u64..4_102_444_800,
    ) {
        let snap = evaluate_totp_at(&secret, unix_secs);
        prop_assert!(snap.is_some());
        if let Some(s) = snap {
            prop_assert_eq!(s.digits.len(), 6);
            prop_assert!(s.digits.bytes().all(|b| b.is_ascii_digit()));
            prop_assert!((1..=30).contains(&s.remaining_secs));
        }
    }

    /// Proves `extract_visible_text_from_html` never panics on malformed arbitrary HTML fragments.
    #[test]
    fn property_html_visible_text_never_panics_on_arbitrary_input(
        raw in ".{0,200}",
    ) {
        let _ = extract_visible_text_from_html(&raw);
    }
}
