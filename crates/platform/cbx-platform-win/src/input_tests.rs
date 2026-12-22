use super::*;

#[test]
fn counterexample_issue63_dual_channel_toggle_dedup_suppresses_echo_but_keeps_double_tap() {
    // Simultaneous `WH_KEYBOARD_LL` (hook=true) + `WM_HOTKEY` (hook=false) within 10ms: deduped.
    assert!(should_dedup_dual_channel_toggle(true, 1_000, false, 1_010));
    assert!(should_dedup_dual_channel_toggle(false, 1_000, true, 1_025));

    // Rapid human double-tap on the SAME channel (`hook=true` -> `hook=true` at +20ms): NOT deduped!
    assert!(!should_dedup_dual_channel_toggle(true, 1_000, true, 1_020));

    // Cross-channel event after >= 45ms window: NOT deduped!
    assert!(!should_dedup_dual_channel_toggle(true, 1_000, false, 1_050));
    assert!(!should_dedup_dual_channel_toggle(false, 0, true, 10));
}
