//! Property-based stateful model and geometric invariant tests for `cbx-shell-fsm`.

use std::collections::HashMap;

use cbx_model::{
    ClipItemId, ClipboardWatchMode, FilterTab, PlatformCapabilities, WindowBlurBehavior,
    WindowPopupPosition,
};
use cbx_shell_fsm::{
    EscResolution, FocusStack, FocusTarget, ListSelectionState, PanelLifecycle, PanelSurfaceMode,
    PopupPositionInput, ShellEvent, ShellFsm, clamp_remembered_origin_to_online_monitors,
    compute_popup_visual_origin,
};
use proptest::prelude::*;
use proptest::test_runner::{Config as ProptestConfig, TestRunner};

fn arb_capabilities() -> impl Strategy<Value = PlatformCapabilities> {
    let watch_mode = prop_oneof![
        Just(ClipboardWatchMode::EventDriven),
        Just(ClipboardWatchMode::WaylandDataControlPolling),
        Just(ClipboardWatchMode::WaylandCompositorRestricted),
        Just(ClipboardWatchMode::Unavailable),
    ];
    prop_oneof![
        Just(PlatformCapabilities::windows_desktop()),
        any::<bool>().prop_map(PlatformCapabilities::macos_cocoa),
        Just(PlatformCapabilities::linux_x11()),
        (any::<bool>(), watch_mode)
            .prop_map(|(xwayland, mode)| PlatformCapabilities::linux_wayland(xwayland, mode)),
    ]
}

fn arb_filter_tab() -> impl Strategy<Value = FilterTab> {
    prop_oneof![
        Just(FilterTab::All),
        Just(FilterTab::Accounts),
        Just(FilterTab::Text),
        Just(FilterTab::Image),
        Just(FilterTab::Code),
        Just(FilterTab::Color),
        Just(FilterTab::Files),
        Just(FilterTab::Favorites),
    ]
}

fn arb_focus_target() -> impl Strategy<Value = FocusTarget> {
    prop_oneof![
        Just(FocusTarget::SearchInput),
        Just(FocusTarget::ClipList),
        Just(FocusTarget::PreviewPane),
        Just(FocusTarget::SettingsPanel),
        Just(FocusTarget::VaultUnlockInput),
        Just(FocusTarget::VaultList),
        Just(FocusTarget::ModalEditor),
        Just(FocusTarget::ContextPopover),
    ]
}

fn arb_surface_mode() -> impl Strategy<Value = PanelSurfaceMode> {
    prop_oneof![
        Just(PanelSurfaceMode::SlimList),
        Just(PanelSurfaceMode::DualWorkspace),
        Just(PanelSurfaceMode::InlineSettings),
    ]
}

fn arb_blur_behavior() -> impl Strategy<Value = WindowBlurBehavior> {
    prop_oneof![
        Just(WindowBlurBehavior::DockRightCapsule),
        Just(WindowBlurBehavior::AutoHide),
    ]
}

#[derive(Debug, Clone)]
enum RawEventRecipe {
    TogglePanel {
        compact_override: Option<bool>,
        default_slim: bool,
        active_tab: FilterTab,
        vault_unlocked: bool,
        dt_ms: u64,
    },
    ShowPanel {
        surface: PanelSurfaceMode,
        active_tab: FilterTab,
        vault_unlocked: bool,
        dt_ms: u64,
    },
    HidePanel {
        dt_ms: u64,
    },
    ToggleCompactSurface,
    OpenSettings {
        dt_ms: u64,
    },
    CloseSettings {
        active_tab: FilterTab,
        vault_unlocked: bool,
        dt_ms: u64,
    },
    SetPinnedOnTop(bool),
    EnterModalDialog,
    ExitModalDialog,
    SetBlurBehavior {
        blur_behavior: WindowBlurBehavior,
        hide_capsule_in_fullscreen: bool,
    },
    FocusPollTick {
        dt_ms: u64,
        os_fg: bool,
        main_active: bool,
        preview_active: bool,
        cursor_over_panel: Option<bool>,
        mouse_just_pressed: bool,
        has_visual_rect: bool,
    },
    CapsuleExpandRequested {
        active_tab: FilterTab,
        vault_unlocked: bool,
        dt_ms: u64,
    },
    PasteCompleted {
        dt_ms: u64,
    },
    FullscreenPollTick {
        fullscreen_active: bool,
        dt_ms: u64,
    },
    PushFocus(FocusTarget),
    RemoveFocus(FocusTarget),
    EscPressed {
        has_search_query: bool,
        dt_ms: u64,
    },
    IdlePollTick {
        quiet_elapsed_ms: u64,
    },
}

fn arb_event_recipe() -> impl Strategy<Value = RawEventRecipe> {
    prop_oneof![
        (
            proptest::option::of(any::<bool>()),
            any::<bool>(),
            arb_filter_tab(),
            any::<bool>(),
            0_u64..=900,
        )
            .prop_map(
                |(compact_override, default_slim, active_tab, vault_unlocked, dt_ms)| {
                    RawEventRecipe::TogglePanel {
                        compact_override,
                        default_slim,
                        active_tab,
                        vault_unlocked,
                        dt_ms,
                    }
                }
            ),
        (
            arb_surface_mode(),
            arb_filter_tab(),
            any::<bool>(),
            0_u64..=900
        )
            .prop_map(|(surface, active_tab, vault_unlocked, dt_ms)| {
                RawEventRecipe::ShowPanel {
                    surface,
                    active_tab,
                    vault_unlocked,
                    dt_ms,
                }
            }),
        (0_u64..=500).prop_map(|dt_ms| RawEventRecipe::HidePanel { dt_ms }),
        Just(RawEventRecipe::ToggleCompactSurface),
        (0_u64..=500).prop_map(|dt_ms| RawEventRecipe::OpenSettings { dt_ms }),
        (arb_filter_tab(), any::<bool>(), 0_u64..=500).prop_map(
            |(active_tab, vault_unlocked, dt_ms)| RawEventRecipe::CloseSettings {
                active_tab,
                vault_unlocked,
                dt_ms,
            }
        ),
        any::<bool>().prop_map(RawEventRecipe::SetPinnedOnTop),
        Just(RawEventRecipe::EnterModalDialog),
        Just(RawEventRecipe::ExitModalDialog),
        (arb_blur_behavior(), any::<bool>()).prop_map(
            |(blur_behavior, hide_capsule_in_fullscreen)| RawEventRecipe::SetBlurBehavior {
                blur_behavior,
                hide_capsule_in_fullscreen,
            }
        ),
        (
            0_u64..=900,
            any::<bool>(),
            any::<bool>(),
            any::<bool>(),
            proptest::option::of(any::<bool>()),
            any::<bool>(),
            any::<bool>(),
        )
            .prop_map(
                |(
                    dt_ms,
                    os_fg,
                    main_active,
                    preview_active,
                    cursor_over_panel,
                    mouse_just_pressed,
                    has_visual_rect,
                )| RawEventRecipe::FocusPollTick {
                    dt_ms,
                    os_fg,
                    main_active,
                    preview_active,
                    cursor_over_panel,
                    mouse_just_pressed,
                    has_visual_rect,
                }
            ),
        (arb_filter_tab(), any::<bool>(), 0_u64..=500).prop_map(
            |(active_tab, vault_unlocked, dt_ms)| RawEventRecipe::CapsuleExpandRequested {
                active_tab,
                vault_unlocked,
                dt_ms,
            }
        ),
        (0_u64..=500).prop_map(|dt_ms| RawEventRecipe::PasteCompleted { dt_ms }),
        (any::<bool>(), 0_u64..=900).prop_map(|(fullscreen_active, dt_ms)| {
            RawEventRecipe::FullscreenPollTick {
                fullscreen_active,
                dt_ms,
            }
        }),
        arb_focus_target().prop_map(RawEventRecipe::PushFocus),
        arb_focus_target().prop_map(RawEventRecipe::RemoveFocus),
        (any::<bool>(), 0_u64..=400).prop_map(|(has_search_query, dt_ms)| {
            RawEventRecipe::EscPressed {
                has_search_query,
                dt_ms,
            }
        }),
        (0_u64..=90_000)
            .prop_map(|quiet_elapsed_ms| RawEventRecipe::IdlePollTick { quiet_elapsed_ms }),
    ]
}

fn assert_focus_stack_invariants(stack: &FocusStack) -> Result<(), TestCaseError> {
    prop_assert!(stack.depth() >= 1, "FocusStack must never be empty");
    let slice = stack.as_slice();
    prop_assert_eq!(slice.len(), stack.depth());
    for (idx, item) in slice.iter().enumerate() {
        prop_assert!(
            !slice[..idx].contains(item),
            "duplicate FocusTarget {:?} in stack {:?}",
            item,
            slice
        );
    }
    Ok(())
}

fn materialize_event(recipe: &RawEventRecipe, clock_ms: &mut u64) -> ShellEvent {
    match *recipe {
        RawEventRecipe::TogglePanel {
            compact_override,
            default_slim,
            active_tab,
            vault_unlocked,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::TogglePanel {
                compact_override,
                default_slim,
                active_tab,
                vault_unlocked,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::ShowPanel {
            surface,
            active_tab,
            vault_unlocked,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::ShowPanel {
                surface,
                active_tab,
                vault_unlocked,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::HidePanel { dt_ms } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::HidePanel { now_ms: *clock_ms }
        }
        RawEventRecipe::ToggleCompactSurface => ShellEvent::ToggleCompactSurface,
        RawEventRecipe::OpenSettings { dt_ms } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::OpenSettings { now_ms: *clock_ms }
        }
        RawEventRecipe::CloseSettings {
            active_tab,
            vault_unlocked,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::CloseSettings {
                active_tab,
                vault_unlocked,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::SetPinnedOnTop(pinned) => ShellEvent::SetPinnedOnTop(pinned),
        RawEventRecipe::EnterModalDialog => ShellEvent::EnterModalDialog,
        RawEventRecipe::ExitModalDialog => ShellEvent::ExitModalDialog,
        RawEventRecipe::SetBlurBehavior {
            blur_behavior,
            hide_capsule_in_fullscreen,
        } => ShellEvent::SetBlurBehavior {
            blur_behavior,
            hide_capsule_in_fullscreen,
        },
        RawEventRecipe::FocusPollTick {
            dt_ms,
            os_fg,
            main_active,
            preview_active,
            cursor_over_panel,
            mouse_just_pressed,
            has_visual_rect,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::FocusPollTick {
                now_ms: *clock_ms,
                os_fg,
                main_active,
                preview_active,
                cursor_over_panel,
                mouse_just_pressed,
                has_visual_rect,
            }
        }
        RawEventRecipe::CapsuleExpandRequested {
            active_tab,
            vault_unlocked,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::CapsuleExpandRequested {
                active_tab,
                vault_unlocked,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::PasteCompleted { dt_ms } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::PasteCompleted { now_ms: *clock_ms }
        }
        RawEventRecipe::FullscreenPollTick {
            fullscreen_active,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::FullscreenPollTick {
                fullscreen_active,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::PushFocus(target) => ShellEvent::PushFocus(target),
        RawEventRecipe::RemoveFocus(target) => ShellEvent::RemoveFocus(target),
        RawEventRecipe::EscPressed {
            has_search_query,
            dt_ms,
        } => {
            *clock_ms = clock_ms.saturating_add(dt_ms);
            ShellEvent::EscPressed {
                has_search_query,
                now_ms: *clock_ms,
            }
        }
        RawEventRecipe::IdlePollTick { quiet_elapsed_ms } => {
            ShellEvent::IdlePollTick { quiet_elapsed_ms }
        }
    }
}

fn verify_unpin_unmodal_close_settings_and_blur_convergence(
    fsm: &mut ShellFsm,
    clock_ms: &mut u64,
    has_visual_rect: bool,
) -> Result<(), TestCaseError> {
    let _ = fsm.step(ShellEvent::SetPinnedOnTop(false));
    while fsm.modal_dialog_depth() > 0 {
        let _ = fsm.step(ShellEvent::ExitModalDialog);
    }
    *clock_ms = clock_ms.saturating_add(10);
    let _ = fsm.step(ShellEvent::CloseSettings {
        active_tab: FilterTab::All,
        vault_unlocked: false,
        now_ms: *clock_ms,
    });
    prop_assert_ne!(fsm.surface(), PanelSurfaceMode::InlineSettings);
    prop_assert!(!fsm.is_blur_exempt());

    *clock_ms = clock_ms.saturating_add(750);
    let _ = fsm.step(ShellEvent::FocusPollTick {
        now_ms: *clock_ms,
        os_fg: false,
        main_active: false,
        preview_active: false,
        cursor_over_panel: Some(false),
        mouse_just_pressed: true,
        has_visual_rect,
    });

    let converged = matches!(
        fsm.lifecycle(),
        PanelLifecycle::Hidden | PanelLifecycle::DockedCapsuleIdle { .. }
    );
    prop_assert!(
        converged,
        "expected standby convergence after blur tick, found {:?}",
        fsm.lifecycle()
    );
    Ok(())
}

#[test]
fn proptest_shell_fsm_never_deadlocks_across_capabilities_and_random_sequences() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    });
    let strategy = (
        arb_capabilities(),
        arb_blur_behavior(),
        any::<bool>(),
        any::<bool>(),
        any::<bool>(),
        proptest::collection::vec(arb_event_recipe(), 1..=80),
    );

    let outcome = runner.run(
        &strategy,
        |(caps, blur_behavior, hide_fs, default_slim, has_visual_rect, recipes)| {
            let mut fsm = ShellFsm::new(caps, blur_behavior, hide_fs, default_slim);
            let mut clock_ms = 1_000_u64;

            for recipe in &recipes {
                let ev = materialize_event(recipe, &mut clock_ms);
                let _ = fsm.step(ev);
                assert_focus_stack_invariants(fsm.focus_stack())?;
                prop_assert_ne!(
                    fsm.prev_non_settings_surface(),
                    PanelSurfaceMode::InlineSettings
                );
            }

            // Branch A: Direct convergence from arbitrary post-sequence state.
            let mut direct_branch = fsm.clone();
            let mut direct_clock = clock_ms;
            verify_unpin_unmodal_close_settings_and_blur_convergence(
                &mut direct_branch,
                &mut direct_clock,
                has_visual_rect,
            )?;

            // Branch B: OpenSettings from arbitrary state must enter visible InlineSettings with
            // SettingsPanel at top of focus stack, then converge to standby once unpinned & closed.
            clock_ms = clock_ms.saturating_add(25);
            let _ = fsm.step(ShellEvent::OpenSettings { now_ms: clock_ms });
            prop_assert!(fsm.is_panel_visible());
            prop_assert_eq!(fsm.surface(), PanelSurfaceMode::InlineSettings);
            prop_assert_eq!(fsm.current_focus(), FocusTarget::SettingsPanel);
            assert_focus_stack_invariants(fsm.focus_stack())?;

            verify_unpin_unmodal_close_settings_and_blur_convergence(
                &mut fsm,
                &mut clock_ms,
                has_visual_rect,
            )?;
            Ok(())
        },
    );
    assert!(outcome.is_ok(), "ShellFsm property failed: {outcome:?}");
}

#[derive(Debug, Clone, Copy)]
enum FocusOp {
    Push(FocusTarget),
    Remove(FocusTarget),
    ReplaceRoot(FocusTarget),
    ResetOpen(FilterTab, bool),
    Escape(bool),
}

fn arb_focus_op() -> impl Strategy<Value = FocusOp> {
    prop_oneof![
        arb_focus_target().prop_map(FocusOp::Push),
        arb_focus_target().prop_map(FocusOp::Remove),
        arb_focus_target().prop_map(FocusOp::ReplaceRoot),
        (arb_filter_tab(), any::<bool>())
            .prop_map(|(tab, unlocked)| FocusOp::ResetOpen(tab, unlocked)),
        any::<bool>().prop_map(FocusOp::Escape),
    ]
}

#[test]
fn proptest_focus_stack_maintains_non_empty_unique_layers_under_random_mutations() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    });
    let strategy = (
        arb_focus_target(),
        proptest::collection::vec(arb_focus_op(), 1..=100),
    );

    let outcome = runner.run(&strategy, |(initial_root, ops)| {
        let mut stack = FocusStack::new(initial_root);
        assert_focus_stack_invariants(&stack)?;

        for op in ops {
            match op {
                FocusOp::Push(t) => stack.push(t),
                FocusOp::Remove(t) => {
                    let _ = stack.remove(t);
                }
                FocusOp::ReplaceRoot(t) => stack.replace_root(t),
                FocusOp::ResetOpen(tab, unlocked) => {
                    let _ = stack.reset_for_panel_open(tab, unlocked);
                }
                FocusOp::Escape(has_query) => {
                    let _ = stack.handle_escape(has_query);
                }
            }
            assert_focus_stack_invariants(&stack)?;
        }

        // Pressing Esc without an active search query must dismiss within `depth()` steps.
        let max_steps = stack.depth();
        let mut dismissed = false;
        for _ in 0..max_steps {
            if stack.handle_escape(false) == EscResolution::DismissPanel {
                dismissed = true;
                break;
            }
            assert_focus_stack_invariants(&stack)?;
        }
        prop_assert!(dismissed, "FocusStack failed to reach DismissPanel on Esc");
        Ok(())
    });
    assert!(outcome.is_ok(), "FocusStack property failed: {outcome:?}");
}

fn arb_monitor_rect(
    min_w: i32,
    max_w: i32,
    min_h: i32,
    max_h: i32,
) -> impl Strategy<Value = (i32, i32, i32, i32)> {
    (
        -6_000_i32..=6_000,
        -4_000_i32..=4_000,
        min_w..=max_w,
        min_h..=max_h,
    )
        .prop_map(|(x, y, w, h)| (x, y, x + w, y + h))
}

fn arb_popup_mode() -> impl Strategy<Value = WindowPopupPosition> {
    prop_oneof![
        Just(WindowPopupPosition::AutoEdge),
        Just(WindowPopupPosition::FollowCursor),
        Just(WindowPopupPosition::FollowCaret),
        Just(WindowPopupPosition::RememberLast),
    ]
}

fn rect_fits_inside_monitor(
    origin: (i32, i32),
    phys_w: i32,
    phys_h: i32,
    monitor: (i32, i32, i32, i32),
) -> bool {
    let (ox, oy) = (i64::from(origin.0), i64::from(origin.1));
    let (pw, ph) = (i64::from(phys_w), i64::from(phys_h));
    let (ml, mt, mr, mb) = (
        i64::from(monitor.0),
        i64::from(monitor.1),
        i64::from(monitor.2),
        i64::from(monitor.3),
    );
    ox >= ml && ox + pw <= mr && oy >= mt && oy + ph <= mb
}

#[test]
fn proptest_multi_monitor_clamping_and_popup_origin_always_land_inside_online_work_area() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 300,
        ..ProptestConfig::default()
    });

    let strategy = (
        280_i32..=1_100,
        320_i32..=1_000,
        -8_i32..=48,
        arb_popup_mode(),
        (-9_000_i32..=9_000, -9_000_i32..=9_000),
        proptest::option::of((-9_000_i32..=9_000, -9_000_i32..=9_000)),
        proptest::option::of(arb_monitor_rect(2, 40, 12, 32)),
        arb_monitor_rect(1_150, 3_840, 1_040, 2_160),
        proptest::collection::vec(arb_monitor_rect(320, 3_840, 240, 2_160), 0..=4),
        proptest::option::of(arb_monitor_rect(640, 2_560, 480, 1_600)),
        0_usize..=5,
    );

    let outcome = runner.run(
        &strategy,
        |(
            phys_w,
            phys_h,
            margin,
            mode,
            remembered,
            cursor_pos,
            caret_rect,
            capable_monitor,
            extra_monitors,
            unplugged_ghost_monitor,
            insert_pos,
        )| {
            let mut online_monitors = extra_monitors;
            let idx = insert_pos.min(online_monitors.len());
            online_monitors.insert(idx, capable_monitor);

            let active_work = unplugged_ghost_monitor.unwrap_or(capable_monitor);

            let clamped = clamp_remembered_origin_to_online_monitors(
                remembered,
                phys_w,
                phys_h,
                margin,
                &online_monitors,
                active_work,
            );
            prop_assert!(
                online_monitors
                    .iter()
                    .any(|&m| rect_fits_inside_monitor(clamped, phys_w, phys_h, m)),
                "clamped origin {clamped:?} (size {phys_w}x{phys_h}) escaped online monitors {online_monitors:?}"
            );

            let popup_origin = compute_popup_visual_origin(PopupPositionInput {
                mode,
                phys_w,
                phys_h,
                margin,
                cursor_pos,
                cursor_work_area: unplugged_ghost_monitor,
                caret_rect,
                caret_work_area: unplugged_ghost_monitor,
                remembered_origin: Some(remembered),
                fallback_work_area: Some(capable_monitor),
                all_work_areas: &online_monitors,
            });
            prop_assert!(popup_origin.is_some());
            if let Some(origin) = popup_origin {
                prop_assert!(
                    online_monitors
                        .iter()
                        .any(|&m| rect_fits_inside_monitor(origin, phys_w, phys_h, m)),
                    "popup origin {origin:?} (mode {mode:?}, size {phys_w}x{phys_h}) escaped online monitors {online_monitors:?}"
                );
            }
            Ok(())
        },
    );
    assert!(
        outcome.is_ok(),
        "Multi-monitor geometry property failed: {outcome:?}"
    );
}

#[derive(Debug, Clone)]
enum ListNavOp {
    InsertFront,
    InsertAt(usize),
    RemoveAt(usize),
    MoveToFront(usize),
    ClearItems,
    MoveBy {
        delta: isize,
        extend: bool,
    },
    MoveHome {
        extend: bool,
    },
    MoveEnd {
        extend: bool,
    },
    ClickRow {
        index: usize,
        toggle_multi: bool,
        extend_range: bool,
    },
    SelectAll,
    ClearMulti,
}

fn arb_list_nav_op() -> impl Strategy<Value = ListNavOp> {
    prop_oneof![
        Just(ListNavOp::InsertFront),
        (0_usize..=32).prop_map(ListNavOp::InsertAt),
        (0_usize..=32).prop_map(ListNavOp::RemoveAt),
        (0_usize..=32).prop_map(ListNavOp::MoveToFront),
        Just(ListNavOp::ClearItems),
        (-6_isize..=6, any::<bool>())
            .prop_map(|(delta, extend)| ListNavOp::MoveBy { delta, extend }),
        any::<bool>().prop_map(|extend| ListNavOp::MoveHome { extend }),
        any::<bool>().prop_map(|extend| ListNavOp::MoveEnd { extend }),
        (0_usize..=40, any::<bool>(), any::<bool>()).prop_map(
            |(index, toggle_multi, extend_range)| ListNavOp::ClickRow {
                index,
                toggle_multi,
                extend_range,
            }
        ),
        Just(ListNavOp::SelectAll),
        Just(ListNavOp::ClearMulti),
    ]
}

#[test]
fn proptest_list_selection_never_out_of_bounds_and_preserves_first_selected_order() {
    let mut runner = TestRunner::new(ProptestConfig {
        cases: 256,
        ..ProptestConfig::default()
    });
    let strategy = (
        0_usize..=16,
        proptest::collection::vec(arb_list_nav_op(), 1..=90),
    );

    let outcome = runner.run(&strategy, |(initial_len, ops)| {
        let mut next_raw_id = 1_i64;
        let mut items: Vec<ClipItemId> = Vec::with_capacity(initial_len);
        for _ in 0..initial_len {
            items.push(ClipItemId(next_raw_id));
            next_raw_id += 1;
        }

        let mut nav = ListSelectionState::new();
        nav.reconcile_items(&items);

        let mut stamp_counter = 1_u64;
        let mut first_selected_stamp: HashMap<ClipItemId, u64> = HashMap::new();

        for op in ops {
            match op {
                ListNavOp::InsertFront => {
                    items.insert(0, ClipItemId(next_raw_id));
                    next_raw_id += 1;
                    nav.reconcile_items(&items);
                }
                ListNavOp::InsertAt(pos) => {
                    let idx = pos.min(items.len());
                    items.insert(idx, ClipItemId(next_raw_id));
                    next_raw_id += 1;
                    nav.reconcile_items(&items);
                }
                ListNavOp::RemoveAt(pos) => {
                    if !items.is_empty() {
                        items.remove(pos % items.len());
                    }
                    nav.reconcile_items(&items);
                }
                ListNavOp::MoveToFront(pos) => {
                    if !items.is_empty() {
                        let id = items.remove(pos % items.len());
                        items.insert(0, id);
                    }
                    nav.reconcile_items(&items);
                }
                ListNavOp::ClearItems => {
                    items.clear();
                    nav.reconcile_items(&items);
                }
                ListNavOp::MoveBy { delta, extend } => {
                    nav.move_by(delta, extend, &items);
                }
                ListNavOp::MoveHome { extend } => {
                    nav.move_home(extend, &items);
                }
                ListNavOp::MoveEnd { extend } => {
                    nav.move_end(extend, &items);
                }
                ListNavOp::ClickRow {
                    index,
                    toggle_multi,
                    extend_range,
                } => {
                    nav.click_row(index, toggle_multi, extend_range, &items);
                }
                ListNavOp::SelectAll => {
                    nav.select_all(&items);
                }
                ListNavOp::ClearMulti => {
                    nav.clear_multi_selection();
                }
            }

            // Update external reference timestamps for active multi-selection membership.
            first_selected_stamp.retain(|id, _| nav.is_selected(*id));
            for &id in nav.selected_ids() {
                first_selected_stamp.entry(id).or_insert_with(|| {
                    let cur = stamp_counter;
                    stamp_counter += 1;
                    cur
                });
            }

            // Invariant 1: indices never go out of bounds.
            if items.is_empty() {
                prop_assert_eq!(nav.focused_index(), None);
                prop_assert_eq!(nav.anchor_index(), None);
                prop_assert_eq!(nav.focused_id(&items), None);
                prop_assert!(nav.selected_ids().is_empty());
                prop_assert!(nav.ordered_selected_ids(&items).is_empty());
            } else {
                if let Some(fidx) = nav.focused_index() {
                    prop_assert!(
                        fidx < items.len(),
                        "focused_index {fidx} out of bounds for len {}",
                        items.len()
                    );
                    prop_assert_eq!(nav.focused_id(&items), Some(items[fidx]));
                }
                if let Some(aidx) = nav.anchor_index() {
                    prop_assert!(
                        aidx < items.len(),
                        "anchor_index {aidx} out of bounds for len {}",
                        items.len()
                    );
                }
            }

            // Invariant 2: multi-selected IDs are unique, live in `items`, and strictly preserve
            // chronological first-selection order.
            let selected = nav.selected_ids();
            let mut prev_stamp = 0_u64;
            for (idx, &id) in selected.iter().enumerate() {
                prop_assert!(items.contains(&id), "stale selected id {id:?}");
                prop_assert!(
                    !selected[..idx].contains(&id),
                    "duplicate selected id {id:?}"
                );
                let stamp = first_selected_stamp.get(&id).copied().unwrap_or(0);
                prop_assert!(
                    stamp > prev_stamp,
                    "first-selection order violated in {selected:?} (stamps: {first_selected_stamp:?})"
                );
                prev_stamp = stamp;
            }

            if !selected.is_empty() {
                prop_assert_eq!(nav.ordered_selected_ids(&items), selected);
            } else if let Some(fid) = nav.focused_id(&items) {
                prop_assert_eq!(nav.ordered_selected_ids(&items), vec![fid]);
            }
        }
        Ok(())
    });
    assert!(
        outcome.is_ok(),
        "ListSelectionState property failed: {outcome:?}"
    );
}
