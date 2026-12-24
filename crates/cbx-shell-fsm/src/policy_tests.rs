use cbx_domain::ClipboardWatchMode;

use super::*;

#[test]
fn shortcut_labels_and_launch_policies_follow_semantic_capabilities() {
    let win = PlatformCapabilities::windows_desktop();
    let mac = PlatformCapabilities::macos_cocoa(true);
    let linux_x11 = PlatformCapabilities::linux_x11();
    let linux_wayland = PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable);

    assert_eq!(primary_shortcut_modifier_label_for(&mac), "Cmd");
    assert_eq!(primary_shortcut_modifier_label_for(&win), "Ctrl");
    assert_eq!(primary_shortcut_modifier_label_for(&linux_x11), "Ctrl");
    assert_eq!(primary_shortcut_modifier_label_for(&linux_wayland), "Ctrl");

    assert_eq!(platform_meta_key_label_for(&mac), "Cmd");
    assert_eq!(platform_meta_key_label_for(&win), "Win");
    assert_eq!(platform_meta_key_label_for(&linux_x11), "Win");

    assert!(should_remember_window_on_launch_for(&mac));
    assert!(!should_remember_window_on_launch_for(&win));
    assert!(!should_remember_window_on_launch_for(&linux_x11));

    assert!(uses_fixed_hover_popup_canvas_for(&win));
    assert!(!uses_fixed_hover_popup_canvas_for(&mac));
    assert!(!uses_fixed_hover_popup_canvas_for(&linux_x11));
    assert!(!uses_fixed_hover_popup_canvas_for(&linux_wayland));

    assert!(uses_custom_hover_popup_shadow_for(&win));
    assert!(uses_custom_hover_popup_shadow_for(&mac));
    assert!(!uses_custom_hover_popup_shadow_for(&linux_x11));
    assert!(!uses_custom_hover_popup_shadow_for(&linux_wayland));

    assert_eq!(
        hover_popup_shadow_margin_for(&win),
        cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL
    );
    assert_eq!(
        hover_popup_shadow_margin_for(&mac),
        cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL
    );
    assert_eq!(hover_popup_shadow_margin_for(&linux_x11), 0.0);
    assert_eq!(hover_popup_shadow_margin_for(&linux_wayland), 0.0);

    assert_eq!(
        hover_popup_canvas_size_for(&win, 260.0, 146.0, 340.0, 560.0),
        (340.0, 560.0)
    );
    assert_eq!(
        hover_popup_canvas_size_for(&mac, 260.0, 146.0, 340.0, 560.0),
        (260.0, 146.0)
    );
    assert_eq!(
        hover_popup_canvas_size_for(&linux_x11, 260.0, 146.0, 340.0, 560.0),
        (260.0, 146.0)
    );
}

#[test]
fn counterexample_macos_hover_popup_reserves_custom_shadow_margin_without_fixed_canvas() {
    let mac = PlatformCapabilities::macos_cocoa(true);
    assert_eq!(
        mac.hover_popup_strategy,
        cbx_domain::HoverPopupSurfaceStrategy::FitToCardCustomShadow
    );
    assert!(!uses_fixed_hover_popup_canvas_for(&mac));
    assert!(uses_custom_hover_popup_shadow_for(&mac));
    assert_eq!(
        hover_popup_shadow_margin_for(&mac),
        cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL
    );
    assert_eq!(
        hover_popup_canvas_size_for(&mac, 280.0, 180.0, 520.0, 520.0),
        (280.0, 180.0)
    );
}

#[test]
fn property_hover_popup_shadow_margin_matches_surface_strategy_invariants() {
    let presets = [
        PlatformCapabilities::windows_desktop(),
        PlatformCapabilities::macos_cocoa(true),
        PlatformCapabilities::macos_cocoa(false),
        PlatformCapabilities::linux_x11(),
        PlatformCapabilities::linux_wayland(true, ClipboardWatchMode::WaylandDataControlPolling),
        PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable),
    ];
    for caps in presets {
        let margin = hover_popup_shadow_margin_for(&caps);
        if uses_custom_hover_popup_shadow_for(&caps) {
            assert_eq!(margin, caps.custom_shadow_margin_logical);
            assert!(margin > 0.0);
        } else {
            assert_eq!(margin, 0.0);
        }
        let (cw, ch) = hover_popup_canvas_size_for(&caps, 240.0, 160.0, 520.0, 520.0);
        if uses_fixed_hover_popup_canvas_for(&caps) {
            assert_eq!((cw, ch), (520.0, 520.0));
        } else {
            assert_eq!((cw, ch), (240.0, 160.0));
        }
    }
}

#[test]
fn focus_policies_follow_strict_os_foreground_focus_capability() {
    let strict = PlatformCapabilities::windows_desktop();
    let merged_mac = PlatformCapabilities::macos_cocoa(true);
    let merged_linux = PlatformCapabilities::linux_x11();

    assert!(!is_panel_initially_focused_for(&strict, false, false));
    assert!(is_panel_initially_focused_for(&merged_linux, false, false));
    assert!(!is_panel_initially_focused_for(&merged_linux, false, true));

    assert!(!needs_window_active_poll_for(&strict, false, false, true));
    assert!(needs_window_active_poll_for(&strict, false, false, false));
    assert!(needs_window_active_poll_for(
        &merged_mac,
        false,
        false,
        true
    ));

    assert!(!resolve_panel_focus_for(&strict, false, true, true));
    assert!(resolve_panel_focus_for(&strict, true, false, false));
    assert!(resolve_panel_focus_for(&merged_linux, false, true, false));
    assert!(resolve_panel_focus_for(&merged_mac, false, false, true));

    assert!(!should_poll_hover_preview_activation_for(&strict));
    assert!(should_poll_hover_preview_activation_for(&merged_mac));
    assert!(should_poll_hover_preview_activation_for(&merged_linux));
}

#[test]
fn custom_capability_toggles_drive_policy_independently_of_os_family() {
    let mut synthetic = PlatformCapabilities::linux_x11();
    synthetic.strict_os_foreground_focus = true;
    synthetic.primary_modifier_is_command = true;
    synthetic.remember_window_on_launch = true;

    assert_eq!(primary_shortcut_modifier_label_for(&synthetic), "Cmd");
    assert_eq!(platform_meta_key_label_for(&synthetic), "Cmd");
    assert!(should_remember_window_on_launch_for(&synthetic));
    assert!(!resolve_panel_focus_for(&synthetic, false, true, true));
    assert!(!should_poll_hover_preview_activation_for(&synthetic));
}

#[test]
fn main_panel_app_id_only_targets_native_wayland_compositor() {
    assert_eq!(
        resolve_main_panel_app_id("Wayland"),
        Some(MAIN_PANEL_WAYLAND_APP_ID.to_owned())
    );
    assert_eq!(resolve_main_panel_app_id("X11"), None);
    assert_eq!(resolve_main_panel_app_id("headless"), None);
    assert_eq!(resolve_main_panel_app_id(""), None);
}

#[test]
fn borderless_wayland_decoration_policy_scopes_strictly_to_native_wayland() {
    assert!(uses_wayland_client_decorations("Wayland"));

    for other in ["X11", "headless", "", "Windows", "macOS", "wayland"] {
        assert!(!uses_wayland_client_decorations(other));
    }
}

#[test]
fn blur_dismiss_respects_settings_and_exemption_guards() {
    assert!(should_dismiss_on_blur(false, false));
    assert!(!should_dismiss_on_blur(true, false));
    assert!(!should_dismiss_on_blur(false, true));
    assert!(!should_dismiss_on_blur(true, true));
}

#[test]
fn tiered_idle_reclamation_transitions_at_10s_and_60s() {
    assert_eq!(
        next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(9)),
        None
    );
    assert_eq!(
        next_idle_reclaim_tier(IdleReclaimTier::Active, Duration::from_secs(10)),
        Some(IdleReclaimTier::LightReclaimed)
    );
    assert_eq!(
        next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(59)),
        None
    );
    assert_eq!(
        next_idle_reclaim_tier(IdleReclaimTier::LightReclaimed, Duration::from_secs(60)),
        Some(IdleReclaimTier::DeepReclaimed)
    );
    assert_eq!(
        next_idle_reclaim_tier(IdleReclaimTier::DeepReclaimed, Duration::from_secs(600)),
        None
    );
}

#[test]
fn standby_poll_interval_backs_off_progressively_while_idle() {
    assert_eq!(
        compute_standby_poll_interval(true, false, IdleReclaimTier::Active),
        Duration::from_millis(16)
    );
    assert_eq!(
        compute_standby_poll_interval(false, false, IdleReclaimTier::Active),
        Duration::from_millis(32)
    );
    assert_eq!(
        compute_standby_poll_interval(false, true, IdleReclaimTier::Active),
        Duration::from_millis(120)
    );
    assert_eq!(
        compute_standby_poll_interval(false, true, IdleReclaimTier::LightReclaimed),
        Duration::from_millis(240)
    );
    assert_eq!(
        compute_standby_poll_interval(false, true, IdleReclaimTier::DeepReclaimed),
        Duration::from_millis(360)
    );
}

#[test]
fn counterexample_search_focus_rejects_panel_summon_hotkey_release_and_submodal_exit() {
    for automatic_trigger in [
        SearchFocusTrigger::PanelSummonOrRestore,
        SearchFocusTrigger::HotkeyPhysicalRelease,
        SearchFocusTrigger::SubmodalDismissed,
    ] {
        assert!(
            !should_focus_search_input(automatic_trigger, true),
            "automatic trigger {automatic_trigger:?} must never auto-focus search input"
        );
        assert!(!should_focus_search_input(automatic_trigger, false));
    }

    assert!(should_focus_search_input(
        SearchFocusTrigger::ExplicitPointerClick,
        true
    ));
    assert!(should_focus_search_input(
        SearchFocusTrigger::ExplicitShortcut,
        true
    ));
    assert!(!should_focus_search_input(
        SearchFocusTrigger::ExplicitPointerClick,
        false
    ));
    assert!(!should_focus_search_input(
        SearchFocusTrigger::ExplicitShortcut,
        false
    ));
}

#[test]
fn counterexample_capsule_hover_expand_still_collapses_on_pointer_leave_after_passive_os_focus() {
    // Reproduces the exact user-reported deadlock:
    // 1. Mini-capsule expands on hover (`hover_expanded = true`).
    // 2. An owned popup closes or residual OS foreground lands on ClipboardX, without the user
    //    clicking the search input, opening an inline form, entering Settings, or pinning.
    let unlocked = HoverExpandLockState {
        hover_expanded: true,
        search_focused: false,
        editing_inline: false,
        on_settings: false,
        window_pinned: false,
    };
    assert!(
        !should_promote_hover_expanded_to_focused(unlocked),
        "passive OS foreground without explicit search/editor/settings/pin must not lock hover-expanded panel"
    );

    let delay = Duration::from_millis(260);
    assert!(!should_collapse_hover_expanded_panel(
        HoverExpandedCollapseInput {
            lock: unlocked,
            already_closing: false,
            pointer_over_any_surface: false,
            elapsed_since_leave: Some(Duration::from_millis(259)),
            collapse_delay: delay,
        }
    ));
    assert!(should_collapse_hover_expanded_panel(
        HoverExpandedCollapseInput {
            lock: unlocked,
            already_closing: false,
            pointer_over_any_surface: false,
            elapsed_since_leave: Some(delay),
            collapse_delay: delay,
        }
    ));

    // Once the user explicitly clicks the search box, pointer-leave auto-collapse pauses so
    // typing is never interrupted mid-sentence.
    let search_locked = HoverExpandLockState {
        search_focused: true,
        ..unlocked
    };
    assert!(should_promote_hover_expanded_to_focused(search_locked));
    assert!(!should_collapse_hover_expanded_panel(
        HoverExpandedCollapseInput {
            lock: search_locked,
            already_closing: false,
            pointer_over_any_surface: false,
            elapsed_since_leave: Some(Duration::from_millis(800)),
            collapse_delay: delay,
        }
    ));
}

#[test]
fn property_hover_expanded_collapse_and_search_focus_gate_invariants() {
    let triggers = [
        SearchFocusTrigger::ExplicitPointerClick,
        SearchFocusTrigger::ExplicitShortcut,
        SearchFocusTrigger::PanelSummonOrRestore,
        SearchFocusTrigger::HotkeyPhysicalRelease,
        SearchFocusTrigger::SubmodalDismissed,
    ];
    for trigger in triggers {
        for arbiter_ok in [false, true] {
            let got = should_focus_search_input(trigger, arbiter_ok);
            let is_explicit = matches!(
                trigger,
                SearchFocusTrigger::ExplicitPointerClick | SearchFocusTrigger::ExplicitShortcut
            );
            assert_eq!(got, arbiter_ok && is_explicit);
        }
    }

    let collapse_delay = Duration::from_millis(240);
    for mask in 0u32..128 {
        let hover_expanded = (mask & 1) != 0;
        let search_focused = (mask & 2) != 0;
        let editing_inline = (mask & 4) != 0;
        let on_settings = (mask & 8) != 0;
        let window_pinned = (mask & 16) != 0;
        let already_closing = (mask & 32) != 0;
        let pointer_over = (mask & 64) != 0;

        let lock = HoverExpandLockState {
            hover_expanded,
            search_focused,
            editing_inline,
            on_settings,
            window_pinned,
        };
        let promoted = should_promote_hover_expanded_to_focused(lock);
        let any_user_lock = search_focused || editing_inline || on_settings || window_pinned;
        assert_eq!(promoted, hover_expanded && any_user_lock);

        for elapsed_opt in [
            None,
            Some(Duration::from_millis(0)),
            Some(Duration::from_millis(239)),
            Some(Duration::from_millis(240)),
            Some(Duration::from_millis(600)),
        ] {
            let collapse = should_collapse_hover_expanded_panel(HoverExpandedCollapseInput {
                lock,
                already_closing,
                pointer_over_any_surface: pointer_over,
                elapsed_since_leave: elapsed_opt,
                collapse_delay,
            });
            let expected = hover_expanded
                && !any_user_lock
                && !already_closing
                && !pointer_over
                && elapsed_opt.is_some_and(|d| d >= collapse_delay);
            assert_eq!(collapse, expected);
        }
    }
}

#[test]
fn counterexample_orphaned_unfocused_full_panel_after_screen_capture_still_dismisses_on_outside_click()
 {
    // Reproduces the exact WeChat Alt+A screenshot bug where a non-hover full panel ended up
    // visible without OS foreground focus (`last_window_focused == false`) and without
    // `awaiting_initial_focus`, leaving outside mouse clicks unable to collapse it back into
    // the mini-capsule.
    let orphaned_idle = UnfocusedPanelDismissInput {
        in_capsule: false,
        closing_to_idle: false,
        hover_expanded: false,
        blur_exempt: false,
        on_settings: false,
        in_open_blur_suppress_window: false,
        last_window_focused: false,
        blur_debounce_elapsed: false,
        clicked_outside: false,
        outside_click_grace_elapsed: true,
    };
    assert_eq!(
        evaluate_unfocused_panel_dismiss(orphaned_idle),
        UnfocusedDismissDecision::KeepOpen
    );

    let clicked_elsewhere = UnfocusedPanelDismissInput {
        clicked_outside: true,
        ..orphaned_idle
    };
    assert_eq!(
        evaluate_unfocused_panel_dismiss(clicked_elsewhere),
        UnfocusedDismissDecision::DismissNow,
        "clicking outside an unfocused non-exempt full panel must always collapse it to standby"
    );

    // Hover-expanded panels also collapse immediately on an explicit outside click while
    // staying open during passive pointer browsing.
    let hover_browsing = UnfocusedPanelDismissInput {
        hover_expanded: true,
        clicked_outside: false,
        ..orphaned_idle
    };
    assert_eq!(
        evaluate_unfocused_panel_dismiss(hover_browsing),
        UnfocusedDismissDecision::KeepOpen
    );
    assert_eq!(
        evaluate_unfocused_panel_dismiss(UnfocusedPanelDismissInput {
            clicked_outside: true,
            ..hover_browsing
        }),
        UnfocusedDismissDecision::DismissNow
    );
}

#[test]
fn property_unfocused_panel_dismiss_has_zero_outside_click_deadlock_states() {
    for mask in 0u32..1024 {
        let input = UnfocusedPanelDismissInput {
            in_capsule: (mask & 1) != 0,
            closing_to_idle: (mask & 2) != 0,
            hover_expanded: (mask & 4) != 0,
            blur_exempt: (mask & 8) != 0,
            on_settings: (mask & 16) != 0,
            in_open_blur_suppress_window: (mask & 32) != 0,
            last_window_focused: (mask & 64) != 0,
            blur_debounce_elapsed: (mask & 128) != 0,
            clicked_outside: (mask & 256) != 0,
            outside_click_grace_elapsed: (mask & 512) != 0,
        };
        let decision = evaluate_unfocused_panel_dismiss(input);

        if input.blur_exempt || input.on_settings {
            assert_eq!(decision, UnfocusedDismissDecision::ExemptResetFocus);
            continue;
        }
        if input.in_capsule || input.closing_to_idle || input.in_open_blur_suppress_window {
            assert_eq!(decision, UnfocusedDismissDecision::KeepOpen);
            continue;
        }

        // Core anti-deadlock invariant: any visible, non-closing, non-exempt history panel
        // past its open guards MUST dismiss immediately when the user clicks outside.
        if input.clicked_outside && input.outside_click_grace_elapsed {
            assert_eq!(
                decision,
                UnfocusedDismissDecision::DismissNow,
                "deadlock detected for outside click state {input:?}"
            );
        }
    }
}

#[test]
fn counterexample_idea_search_everywhere_summon_starts_in_passive_overlay_and_stays_open_while_anchor_lives()
 {
    assert_eq!(
        initial_panel_focus_mode(false),
        PanelFocusMode::PassiveOverlay
    );
    assert_eq!(initial_panel_focus_mode(true), PanelFocusMode::ActiveInput);

    // While IDEA's Search Everywhere remains the foreground anchor, the passive overlay stays
    // open without stealing focus, then dismisses on outside click or external window switch.
    let steady = PassiveOverlayPollInput {
        in_capsule: false,
        closing_to_idle: false,
        hover_expanded: false,
        window_pinned: false,
        transient_blur_exempt: false,
        on_settings: false,
        in_open_blur_suppress_window: false,
        clicked_outside: false,
        outside_click_grace_elapsed: true,
        has_anchor_target: true,
        anchor_still_foreground: true,
        anchor_switch_grace_elapsed: true,
    };
    assert_eq!(
        evaluate_passive_overlay_poll(steady),
        PassiveOverlayPollDecision::KeepPassiveHooked
    );

    assert_eq!(
        evaluate_passive_overlay_poll(PassiveOverlayPollInput {
            clicked_outside: true,
            ..steady
        }),
        PassiveOverlayPollDecision::DismissToStandby
    );
    assert_eq!(
        evaluate_passive_overlay_poll(PassiveOverlayPollInput {
            anchor_still_foreground: false,
            ..steady
        }),
        PassiveOverlayPollDecision::DismissToStandby
    );
}

#[test]
fn property_passive_overlay_poll_never_enters_unpinned_split_brain_and_honors_exemptions() {
    for mask in 0u32..4096 {
        let input = PassiveOverlayPollInput {
            in_capsule: (mask & 1) != 0,
            closing_to_idle: (mask & 2) != 0,
            hover_expanded: (mask & 4) != 0,
            window_pinned: (mask & 8) != 0,
            transient_blur_exempt: (mask & 16) != 0,
            on_settings: (mask & 32) != 0,
            in_open_blur_suppress_window: (mask & 64) != 0,
            clicked_outside: (mask & 128) != 0,
            outside_click_grace_elapsed: (mask & 256) != 0,
            has_anchor_target: (mask & 512) != 0,
            anchor_still_foreground: (mask & 1024) != 0,
            anchor_switch_grace_elapsed: (mask & 2048) != 0,
        };
        let decision = evaluate_passive_overlay_poll(input);

        // Axiom: unpinned panels can NEVER yield to PinnedBystander (no split-brain leak).
        if !input.window_pinned {
            assert_ne!(
                decision,
                PassiveOverlayPollDecision::YieldPinnedToBystander,
                "unpinned panel must never release passive hook while remaining visible: {input:?}"
            );
        }

        // Transient exemptions (held summon chord, context menu, resize, modal) must retain
        // passive keyboard authority instead of disarming into a dead unfocused state.
        if input.transient_blur_exempt
            || input.on_settings
            || input.in_capsule
            || input.closing_to_idle
            || input.in_open_blur_suppress_window
        {
            assert_eq!(
                decision,
                PassiveOverlayPollDecision::KeepPassiveHooked,
                "transiently exempt or suppressed state must retain passive hook: {input:?}"
            );
            continue;
        }
        if input.clicked_outside && input.outside_click_grace_elapsed {
            let expected = if input.window_pinned {
                PassiveOverlayPollDecision::YieldPinnedToBystander
            } else {
                PassiveOverlayPollDecision::DismissToStandby
            };
            assert_eq!(decision, expected, "outside click mismatch: {input:?}");
        }
    }
}

#[test]
fn counterexample_issue63_transient_exemption_keeps_hook_while_explicit_pin_enters_bystander() {
    let base = PassiveOverlayPollInput {
        in_capsule: false,
        closing_to_idle: false,
        hover_expanded: false,
        window_pinned: false,
        transient_blur_exempt: true,
        on_settings: false,
        in_open_blur_suppress_window: false,
        clicked_outside: false,
        outside_click_grace_elapsed: true,
        has_anchor_target: true,
        anchor_still_foreground: false,
        anchor_switch_grace_elapsed: true,
    };
    // Issue #63 split-brain prevention: transient exemption + transient foreground child change
    // must KEEP passive keyboard hook armed, never disarming silently!
    assert_eq!(
        evaluate_passive_overlay_poll(base),
        PassiveOverlayPollDecision::KeepPassiveHooked
    );

    let pinned_steady = PassiveOverlayPollInput {
        window_pinned: true,
        transient_blur_exempt: false,
        anchor_still_foreground: true,
        ..base
    };
    assert_eq!(
        evaluate_passive_overlay_poll(pinned_steady),
        PassiveOverlayPollDecision::KeepPassiveHooked
    );

    let outside_click = PassiveOverlayPollInput {
        clicked_outside: true,
        ..pinned_steady
    };
    assert_eq!(
        evaluate_passive_overlay_poll(outside_click),
        PassiveOverlayPollDecision::YieldPinnedToBystander
    );

    let external_window_switch = PassiveOverlayPollInput {
        anchor_still_foreground: false,
        ..pinned_steady
    };
    assert_eq!(
        evaluate_passive_overlay_poll(external_window_switch),
        PassiveOverlayPollDecision::YieldPinnedToBystander
    );
}

#[test]
fn counterexample_auto_hide_history_panel_stays_topmost_while_visible_and_yields_to_modal_or_settings()
 {
    // Hotkey-summoned history panel under AutoHide (unpinned, not on settings, no modal)
    // must stay topmost while visible so frontmost or floating external apps never occlude it.
    assert!(resolve_visible_panel_topmost(false, false, false));

    // Opening Settings without an explicit window pin drops to normal z-order so users can
    // switch to an external browser or document without Settings covering it.
    assert!(!resolve_visible_panel_topmost(true, false, false));
    assert!(resolve_visible_panel_topmost(true, false, true));

    // Active native OS file/confirm dialogs always take z-order precedence over the panel.
    assert!(!resolve_visible_panel_topmost(false, true, true));
    assert!(!resolve_visible_panel_topmost(true, true, true));
}

#[test]
fn property_visible_panel_topmost_invariants() {
    for mask in 0u8..8 {
        let on_settings = (mask & 1) != 0;
        let has_modal = (mask & 2) != 0;
        let pinned = (mask & 4) != 0;
        let topmost = resolve_visible_panel_topmost(on_settings, has_modal, pinned);

        if has_modal {
            assert!(!topmost, "modal dialog must always clear topmost");
        } else if !on_settings {
            assert!(
                topmost,
                "visible history/capsule surface without modal must always stay topmost"
            );
        } else {
            assert_eq!(topmost, pinned);
        }
    }
}

#[test]
fn counterexample_passive_overlay_unfocused_tick_preserves_batch_mode_and_popovers() {
    // Summoned dual-pane panel resting in PassiveOverlay has `now_focused == false` by design.
    // Periodic 30ms focus polls must never dismiss batch mode or popovers while the user
    // interacts inside the panel and the external anchor window has not changed.
    let passive_steady = TransientPopoverPollInput {
        in_capsule: false,
        closing_to_idle: false,
        hover_expanded: false,
        focus_mode: PanelFocusMode::PassiveOverlay,
        passive_hook_supported: true,
        now_focused: false,
        last_window_focused: false,
        in_open_blur_suppress_window: false,
        clicked_outside: false,
        has_anchor_target: true,
        anchor_still_foreground: true,
        anchor_switch_grace_elapsed: true,
    };
    assert!(!should_dismiss_transient_popovers_on_poll(passive_steady));

    // Clicking outside the panel immediately closes transient popovers.
    assert!(should_dismiss_transient_popovers_on_poll(
        TransientPopoverPollInput {
            clicked_outside: true,
            ..passive_steady
        }
    ));

    // Switching to a different external foreground window closes transient popovers.
    assert!(should_dismiss_transient_popovers_on_poll(
        TransientPopoverPollInput {
            anchor_still_foreground: false,
            ..passive_steady
        }
    ));

    // During asynchronous promotion from PassiveOverlay -> ActiveInput (`last_window_focused`
    // armed while `now_focused` has not settled yet), the promotion blur-suppression window
    // prevents premature dismissal of newly opened input modals (such as batch group creation).
    assert!(!should_dismiss_transient_popovers_on_poll(
        TransientPopoverPollInput {
            focus_mode: PanelFocusMode::ActiveInput,
            last_window_focused: true,
            in_open_blur_suppress_window: true,
            ..passive_steady
        }
    ));
}

#[test]
fn counterexample_blind_drag_native_fallback_avoids_toolkit_move_on_macos_windows_and_x11() {
    use cbx_domain::ClipboardWatchMode;

    // macOS must route blind-drag fallback through `begin_native_window_drag()` (never GPUI's
    // unchecked `performWindowDragWithEvent:` inside a `MouseMoveEvent`), and X11/Windows
    // already own their native drag initiators; only Wayland requires `xdg_toplevel.move`.
    assert!(!should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::macos_cocoa(true)
    ));
    assert!(!should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::macos_cocoa(false)
    ));
    assert!(!should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::windows_desktop()
    ));
    assert!(!should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::linux_x11()
    ));
    assert!(should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::linux_wayland(
            true,
            ClipboardWatchMode::WaylandDataControlEventStream
        )
    ));
    assert!(should_use_toolkit_window_move_for_blind_drag(
        &PlatformCapabilities::linux_wayland(false, ClipboardWatchMode::Unavailable)
    ));
}

#[test]
fn property_transient_popover_poll_dismissal_invariants() {
    for mask in 0u16..(1u16 << 12) {
        let input = TransientPopoverPollInput {
            in_capsule: (mask & (1 << 0)) != 0,
            closing_to_idle: (mask & (1 << 1)) != 0,
            hover_expanded: (mask & (1 << 2)) != 0,
            focus_mode: if (mask & (1 << 3)) != 0 {
                PanelFocusMode::ActiveInput
            } else {
                PanelFocusMode::PassiveOverlay
            },
            passive_hook_supported: (mask & (1 << 4)) != 0,
            now_focused: (mask & (1 << 5)) != 0,
            last_window_focused: (mask & (1 << 6)) != 0,
            in_open_blur_suppress_window: (mask & (1 << 7)) != 0,
            clicked_outside: (mask & (1 << 8)) != 0,
            has_anchor_target: (mask & (1 << 9)) != 0,
            anchor_still_foreground: (mask & (1 << 10)) != 0,
            anchor_switch_grace_elapsed: (mask & (1 << 11)) != 0,
        };
        let dismiss = should_dismiss_transient_popovers_on_poll(input);

        if input.in_capsule || input.closing_to_idle {
            assert!(!dismiss);
            continue;
        }
        if input.clicked_outside {
            assert!(dismiss);
            continue;
        }
        if input.now_focused || input.in_open_blur_suppress_window {
            assert!(!dismiss);
            continue;
        }
        if input.hover_expanded {
            assert!(!dismiss);
            continue;
        }
        if matches!(input.focus_mode, PanelFocusMode::PassiveOverlay)
            && input.passive_hook_supported
        {
            let expected = input.has_anchor_target
                && input.anchor_switch_grace_elapsed
                && !input.anchor_still_foreground;
            assert_eq!(dismiss, expected);
        } else {
            assert_eq!(dismiss, input.last_window_focused);
        }
    }
}

proptest::proptest! {
    #[test]
    fn property_wayland_client_decorations_only_targets_exact_wayland_compositor(
        compositor in "[A-Za-z0-9_\\- ]{0,24}"
    ) {
        proptest::prop_assert_eq!(
            uses_wayland_client_decorations(&compositor),
            compositor == "Wayland"
        );
    }
}
