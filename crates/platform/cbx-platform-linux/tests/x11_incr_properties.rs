//! Property-based invariant and counterexample tests for the X11 `INCR` clipboard state machine.

use std::collections::BTreeSet;
use std::time::Duration;

use cbx_platform_linux::{
    X11_INCR_CHUNK_IDLE_TIMEOUT, X11_INCR_READ_TOTAL_TIMEOUT, X11_INCR_WRITE_CHUNK_BYTES,
    X11IncrReadAccumulator, X11IncrReadClock, X11IncrReadStep, X11IncrWriteTable,
    X11IncrWriteTransfer, is_x11_selection_owner_torn,
};
use proptest::prelude::*;

#[test]
fn counterexample_x11_incr_write_transfer_and_owner_tear_detection() {
    assert!(!X11IncrWriteTransfer::needs_incr(
        X11_INCR_WRITE_CHUNK_BYTES,
        X11_INCR_WRITE_CHUNK_BYTES
    ));
    assert!(X11IncrWriteTransfer::needs_incr(
        X11_INCR_WRITE_CHUNK_BYTES + 1,
        X11_INCR_WRITE_CHUNK_BYTES
    ));

    let payload: Vec<u8> = (0u8..=255).cycle().take(500 * 1024 + 17).collect();
    let mut tx = X11IncrWriteTransfer::new(payload.clone(), X11_INCR_WRITE_CHUNK_BYTES);
    assert_eq!(tx.total_bytes(), payload.len());
    let mut rebuilt = Vec::new();
    let mut chunks = 0usize;
    let mut saw_empty_sentinel = false;
    while let Some(chunk) = tx.next_chunk() {
        assert!(chunk.len() <= X11_INCR_WRITE_CHUNK_BYTES);
        if chunk.is_empty() {
            saw_empty_sentinel = true;
            assert!(tx.is_finished());
        } else {
            assert!(!saw_empty_sentinel);
            rebuilt.extend_from_slice(chunk);
        }
        chunks += 1;
    }
    assert!(saw_empty_sentinel);
    assert_eq!(chunks, 4);
    assert_eq!(rebuilt, payload);
    assert_eq!(tx.next_chunk(), None);

    assert!(!is_x11_selection_owner_torn(0x1001, 0x1001));
    assert!(is_x11_selection_owner_torn(0x1001, 0x2002));
    assert!(is_x11_selection_owner_torn(0x1001, 0));
    assert!(!is_x11_selection_owner_torn(0, 0x2002));
}

#[test]
fn counterexample_x11_incr_write_table_unsubscribes_on_all_exit_paths_without_premature_drop() {
    const SELF_WIN: u64 = 0x10;
    const WIN_A: u64 = 0xA1;
    const WIN_B: u64 = 0xB2;
    const WIN_C: u64 = 0xC3;

    let mut table: X11IncrWriteTable<u64, u64, u64> = X11IncrWriteTable::new(SELF_WIN, 2);

    // 1. Concurrent transfers on the same external window subscribe once and only unsubscribe once
    //    both transfers finish.
    let fx1 = table.begin_transfer(WIN_A, 1, 10, X11IncrWriteTransfer::new(vec![1; 4], 4), 100);
    assert_eq!(fx1.subscribe_window, Some(WIN_A));
    assert!(fx1.unsubscribe_windows.is_empty());

    let fx2 = table.begin_transfer(WIN_A, 2, 11, X11IncrWriteTransfer::new(vec![2; 4], 4), 110);
    assert_eq!(fx2.subscribe_window, None);
    assert!(fx2.unsubscribe_windows.is_empty());

    // Finish property 1 (1 data chunk + 1 empty sentinel): WIN_A must stay subscribed for prop 2.
    assert_eq!(table.on_property_delete(WIN_A, 1, 120, |_, _| {}), None);
    assert_eq!(table.on_property_delete(WIN_A, 1, 130, |_, _| {}), None);
    assert!(table.is_window_subscribed(WIN_A));

    // Finish property 2: WIN_A drops to 0 active transfers and must be unsubscribed immediately.
    assert_eq!(table.on_property_delete(WIN_A, 2, 140, |_, _| {}), None);
    assert_eq!(
        table.on_property_delete(WIN_A, 2, 150, |_, _| {}),
        Some(WIN_A)
    );
    assert!(!table.is_window_subscribed(WIN_A));

    // 2. Capacity eviction unsubscribes evicted external requestor while subscribing newcomer.
    assert_eq!(
        table
            .begin_transfer(WIN_A, 1, 10, X11IncrWriteTransfer::new(vec![1; 8], 4), 200)
            .subscribe_window,
        Some(WIN_A)
    );
    assert_eq!(
        table
            .begin_transfer(WIN_B, 1, 10, X11IncrWriteTransfer::new(vec![1; 8], 4), 210)
            .subscribe_window,
        Some(WIN_B)
    );
    let evict_fx =
        table.begin_transfer(WIN_C, 1, 10, X11IncrWriteTransfer::new(vec![1; 8], 4), 220);
    assert_eq!(evict_fx.unsubscribe_windows, vec![WIN_A]);
    assert_eq!(evict_fx.subscribe_window, Some(WIN_C));
    assert!(!table.is_window_subscribed(WIN_A));

    // 3. Timeout eviction unsubscribes expired WIN_B while keeping active WIN_C subscribed.
    assert_eq!(table.evict_expired(|last| last <= 210), vec![WIN_B]);
    assert!(!table.is_window_subscribed(WIN_B));
    assert!(table.is_window_subscribed(WIN_C));

    // 4. Claim/Clear/SelectionClear (`clear_all`) unsubscribes all remaining external requestors.
    assert_eq!(table.clear_all(), vec![WIN_C]);
    assert_eq!(table.subscribed_window_count(), 0);

    // 5. Self-window requests never emit subscribe/unsubscribe side effects.
    let self_fx = table.begin_transfer(
        SELF_WIN,
        9,
        10,
        X11IncrWriteTransfer::new(vec![9; 4], 4),
        300,
    );
    assert_eq!(self_fx.subscribe_window, None);
    assert!(self_fx.unsubscribe_windows.is_empty());
    assert!(table.clear_all().is_empty());
}

#[test]
fn counterexample_x11_incr_read_clock_refreshes_on_chunks_and_caps_at_total_timeout() {
    let mut clock = X11IncrReadClock::default_transfer();
    assert_eq!(X11_INCR_CHUNK_IDLE_TIMEOUT, Duration::from_millis(600));
    assert_eq!(X11_INCR_READ_TOTAL_TIMEOUT, Duration::from_secs(5));

    // 1. Large PNG streaming one chunk every 350ms past 600ms total must NOT time out at 700ms.
    for chunk_idx in 1..=6u64 {
        let elapsed = Duration::from_millis(chunk_idx * 350);
        let rem = clock.remaining_wait(elapsed);
        assert!(
            rem.is_some(),
            "chunk {chunk_idx} at {elapsed:?} must not be truncated by fixed 600ms deadline"
        );
        clock.record_chunk_received(elapsed);
    }

    // 2. Stalling 600ms after the last chunk at 2100ms aborts at 2700ms instead of hanging 5s.
    assert_eq!(
        clock.remaining_wait(Duration::from_millis(2699)),
        Some(Duration::from_millis(1))
    );
    assert_eq!(clock.remaining_wait(Duration::from_millis(2700)), None);

    // 3. Slow-drip sender pacing every 400ms still hits the hard 5s overall ceiling.
    let mut slow_clock = X11IncrReadClock::default_transfer();
    for step in 1..=12u64 {
        let elapsed = Duration::from_millis(step * 400);
        assert!(slow_clock.remaining_wait(elapsed).is_some());
        slow_clock.record_chunk_received(elapsed);
    }
    // At 4800ms, only 200ms remain before the 5000ms overall ceiling (not 600ms idle).
    assert_eq!(
        slow_clock.remaining_wait(Duration::from_millis(4800)),
        Some(Duration::from_millis(200))
    );
    assert_eq!(slow_clock.remaining_wait(Duration::from_millis(5000)), None);
}

#[test]
fn counterexample_x11_incr_cancel_on_slot_reuse_and_fail_closed_oversized_binary_read() {
    // 1. Reusing `(WIN_A, prop=1)` for a non-INCR request cancels the stale INCR transfer and
    //    unsubscribes WIN_A immediately so subsequent PropertyDelete cannot overwrite prop=1.
    let mut table: X11IncrWriteTable<u64, u64, u64> = X11IncrWriteTable::new(0x10, 4);
    assert_eq!(
        table
            .begin_transfer(
                0xA1,
                1,
                99,
                X11IncrWriteTransfer::new(vec![0xFF; 16], 4),
                10
            )
            .subscribe_window,
        Some(0xA1)
    );
    assert_eq!(table.cancel_transfer(0xA1, 1), Some(0xA1));
    assert!(!table.is_window_subscribed(0xA1));
    let mut emitted_stale_chunk = false;
    assert_eq!(
        table.on_property_delete(0xA1, 1, 20, |_, _| emitted_stale_chunk = true),
        None
    );
    assert!(
        !emitted_stale_chunk,
        "canceled INCR transfer must not emit stale chunks on later PropertyDelete"
    );

    // 2. Non-truncatable binary/PNG/native-format INCR stream exceeding `max_bytes` (via multi-chunk
    //    overflow OR single-chunk `bytes_after > 0`) must fail-closed with `None`, while an exact
    //    `max_bytes` payload followed by an empty sentinel completes cleanly.
    let mut exact_png = X11IncrReadAccumulator::new(8, true);
    assert_eq!(
        exact_png.push_chunk(42, 8, 1, &[1, 2, 3, 4], 0),
        X11IncrReadStep::Continue
    );
    assert_eq!(
        exact_png.push_chunk(42, 8, 1, &[5, 6, 7, 8], 0),
        X11IncrReadStep::Continue
    );
    assert_eq!(
        exact_png.push_chunk(42, 8, 1, &[], 0),
        X11IncrReadStep::Completed
    );
    assert_eq!(
        exact_png.finish(),
        Some((42, 8, 8, vec![1, 2, 3, 4, 5, 6, 7, 8]))
    );

    let mut oversized_png = X11IncrReadAccumulator::new(8, true);
    assert_eq!(
        oversized_png.push_chunk(42, 8, 1, &[1; 6], 0),
        X11IncrReadStep::Continue
    );
    assert_eq!(
        oversized_png.push_chunk(42, 8, 1, &[2; 4], 0),
        X11IncrReadStep::OversizedRejected
    );
    assert_eq!(oversized_png.finish(), None);

    let mut single_chunk_after = X11IncrReadAccumulator::new(8, true);
    assert_eq!(
        single_chunk_after.push_chunk(42, 8, 1, &[9; 8], 136),
        X11IncrReadStep::OversizedRejected
    );
    assert_eq!(single_chunk_after.finish(), None);

    // 3. Truncatable plain-text INCR stream caps bytes AND keeps `total_items == bytes.len()`.
    let mut truncated_text = X11IncrReadAccumulator::new(8, false);
    assert_eq!(
        truncated_text.push_chunk(42, 8, 1, b"hello", 0),
        X11IncrReadStep::Continue
    );
    assert_eq!(
        truncated_text.push_chunk(42, 8, 1, b" world!!!", 0),
        X11IncrReadStep::Truncated
    );
    assert_eq!(
        truncated_text.finish(),
        Some((42, 8, 8, b"hello wo".to_vec()))
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// Proves `X11IncrWriteTransfer` slices arbitrary payloads strictly within `chunk_size`,
    /// terminates with exactly one empty sentinel chunk, and reassembles byte-for-byte identically.
    #[test]
    fn property_x11_incr_write_transfer_reassembles_exact_payload_within_chunk_cap(
        payload in prop::collection::vec(any::<u8>(), 0..4096),
        chunk_size in 1usize..512,
    ) {
        let mut transfer = X11IncrWriteTransfer::new(payload.clone(), chunk_size);
        let mut reassembled = Vec::with_capacity(payload.len());
        let mut empty_count = 0usize;
        while let Some(chunk) = transfer.next_chunk() {
            prop_assert!(chunk.len() <= chunk_size);
            if chunk.is_empty() {
                empty_count += 1;
                prop_assert!(transfer.is_finished());
            } else {
                prop_assert_eq!(empty_count, 0);
                reassembled.extend_from_slice(chunk);
            }
        }
        prop_assert_eq!(empty_count, 1);
        prop_assert_eq!(reassembled, payload);
        prop_assert_eq!(transfer.next_chunk(), None);
    }

    /// Proves `X11IncrWriteTable` keeps external requestor `PropertyChangeMask` subscriptions in
    /// exact 1:1 bijection with active non-self transfers across arbitrary interleavings of
    /// starts, chunk completions, timeouts, capacity evictions, and ownership clears.
    #[test]
    fn property_x11_incr_write_table_subscription_set_always_matches_active_external_requestors(
        max_active in 1usize..6,
        ops in prop::collection::vec((0u8..5, 0u64..6, 1u64..4, 1usize..12), 1..60),
    ) {
        const SELF_WIN: u64 = 0;
        let mut table: X11IncrWriteTable<u64, u64, u64> = X11IncrWriteTable::new(SELF_WIN, max_active);
        let mut server_subscribed: BTreeSet<u64> = BTreeSet::new();
        let mut now: u64 = 10;

        for (op_kind, win, prop_atom, payload_len) in ops {
            now += 10;
            match op_kind {
                0 => {
                    let fx = table.begin_transfer(
                        win,
                        prop_atom,
                        prop_atom + 100,
                        X11IncrWriteTransfer::new(vec![0xAB; payload_len], 4),
                        now,
                    );
                    for w in fx.unsubscribe_windows {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.remove(&w),
                            "unsubscribed window {w} that was not subscribed"
                        );
                    }
                    if let Some(w) = fx.subscribe_window {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.insert(w),
                            "double-subscribed external requestor window {w}"
                        );
                    }
                }
                1 => {
                    if let Some(w) = table.on_property_delete(win, prop_atom, now, |_, _| {}) {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.remove(&w),
                            "completion unsubscribed non-subscribed window {w}"
                        );
                    }
                }
                2 => {
                    let cutoff = now.saturating_sub(35);
                    for w in table.evict_expired(|last| last <= cutoff) {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.remove(&w),
                            "timeout eviction unsubscribed non-subscribed window {w}"
                        );
                    }
                }
                3 => {
                    let prev_len = table.len();
                    let unsub = table.cancel_transfer(win, prop_atom);
                    if let Some(w) = unsub {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.remove(&w),
                            "cancel_transfer unsubscribed non-subscribed window {w}"
                        );
                        prop_assert!(table.len() < prev_len);
                    }
                    // After canceling `(win, prop_atom)`, subsequent PropertyDelete must be a no-op.
                    let mut stale_sent = false;
                    prop_assert_eq!(
                        table.on_property_delete(win, prop_atom, now, |_, _| stale_sent = true),
                        None
                    );
                    prop_assert!(!stale_sent, "canceled transfer still emitted a chunk");
                }
                _ => {
                    for w in table.clear_all() {
                        prop_assert_ne!(w, SELF_WIN);
                        prop_assert!(
                            server_subscribed.remove(&w),
                            "clear_all unsubscribed non-subscribed window {w}"
                        );
                    }
                    prop_assert!(server_subscribed.is_empty());
                }
            }

            prop_assert!(table.len() <= max_active);
            prop_assert_eq!(table.subscribed_window_count(), server_subscribed.len());
            for candidate_win in 0u64..6 {
                prop_assert_eq!(
                    table.is_window_subscribed(candidate_win),
                    server_subscribed.contains(&candidate_win)
                );
            }
            prop_assert!(!server_subscribed.contains(&SELF_WIN));
        }

        for w in table.clear_all() {
            prop_assert!(server_subscribed.remove(&w));
        }
        prop_assert!(server_subscribed.is_empty());
        prop_assert!(table.is_empty());
    }

    /// Proves `X11IncrReadClock` refreshes per-chunk idle timeout on every chunk while strictly
    /// enforcing both the idle window and the hard total transfer ceiling.
    #[test]
    fn property_x11_incr_read_clock_honors_idle_refresh_and_hard_total_ceiling(
        idle_ms in 50u64..1000,
        total_ms in 100u64..8000,
        deltas in prop::collection::vec(1u64..900, 1..20),
    ) {
        let idle = Duration::from_millis(idle_ms);
        let total = Duration::from_millis(total_ms);
        let mut clock = X11IncrReadClock::new(idle, total);
        let mut elapsed = Duration::ZERO;
        let mut last_chunk = Duration::ZERO;

        for step_ms in deltas {
            elapsed += Duration::from_millis(step_ms);
            let expected = total.checked_sub(elapsed).and_then(|tot_rem| {
                let idle_rem = last_chunk.saturating_add(idle).checked_sub(elapsed)?;
                let min_rem = tot_rem.min(idle_rem);
                (!min_rem.is_zero()).then_some(min_rem)
            });
            let actual = clock.remaining_wait(elapsed);
            prop_assert_eq!(actual, expected);
            if actual.is_some() {
                clock.record_chunk_received(elapsed);
                last_chunk = elapsed;
            }
        }
    }

    /// Proves `X11IncrReadAccumulator` reassembles exact in-budget streams (including exact-cap
    /// transfers), rejects oversized binary streams fail-closed when `reject_oversized == true`,
    /// and preserves accurate item counts on bounded prefix truncation when `reject_oversized == false`.
    #[test]
    fn property_x11_incr_read_accumulator_enforces_exact_cap_and_fail_closed_oversized(
        chunks in prop::collection::vec(prop::collection::vec(any::<u8>(), 1..64), 1..12),
        max_bytes in 1usize..256,
        reject_oversized in any::<bool>(),
    ) {
        let full: Vec<u8> = chunks.iter().flatten().copied().collect();
        let mut acc = X11IncrReadAccumulator::new(max_bytes, reject_oversized);
        let mut terminal: Option<X11IncrReadStep> = None;

        for chunk in &chunks {
            let step = acc.push_chunk(77, 8, 1, chunk, 0);
            if step != X11IncrReadStep::Continue {
                terminal = Some(step);
                break;
            }
        }
        if terminal.is_none() {
            terminal = Some(acc.push_chunk(77, 8, 1, &[], 0));
        }

        if full.len() <= max_bytes {
            prop_assert_eq!(terminal, Some(X11IncrReadStep::Completed));
            let res = acc.finish();
            prop_assert_eq!(res, Some((77, 8, full.len(), full)));
        } else if reject_oversized {
            prop_assert_eq!(terminal, Some(X11IncrReadStep::OversizedRejected));
            prop_assert_eq!(acc.finish(), None);
        } else {
            prop_assert_eq!(terminal, Some(X11IncrReadStep::Truncated));
            let res = acc.finish();
            prop_assert_eq!(res, Some((77, 8, max_bytes, full[..max_bytes].to_vec())));
        }
    }
}
