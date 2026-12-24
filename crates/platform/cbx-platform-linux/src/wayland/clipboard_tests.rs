use std::thread;
use std::time::Duration;

use cbx_domain::AppConfig;
use cbx_platform_shared::{
    LINUX_CONFIDENTIAL_TARGET_NAMES, WaylandImagePollThrottle, WaylandWatchStreamTracker,
    should_resync_wayland_baseline,
};

use super::*;

#[test]
fn counterexample_wayland_watch_gate_fast_pause_resume_and_timed_pause_resync_baseline() {
    // 1. Explicit pause -> copy secret -> fast resume before event read: epoch advance blocks
    //    capturing the paused-period secret.
    let gate = CaptureGate::from_config(&AppConfig::default());
    let suppressor = SelfWriteSuppressor::new();
    let mut tracker =
        WaylandWatchStreamTracker::new_active(Some("before"), gate.resume_baseline_epoch());
    gate.pause_indefinitely();
    gate.resume_and_sync(&suppressor, None);
    let is_paused = gate.is_paused();
    let resume_epoch = gate.resume_baseline_epoch();
    assert!(!is_paused);
    assert!(
        !tracker.on_stream_event(is_paused, resume_epoch, || Some("paused-secret")),
        "event arriving after fast pause-resume must silently resync baseline"
    );
    assert!(
        tracker.on_stream_event(gate.is_paused(), gate.resume_baseline_epoch(), || Some(
            "post-resume-public"
        ),)
    );

    // 2. Timed pause expires right when `is_paused()` is queried: reading `is_paused()`
    //    before `resume_baseline_epoch()` observes the incremented epoch and blocks capture.
    gate.pause_for(Duration::from_millis(1));
    thread::sleep(Duration::from_millis(5));
    let paused_after_expiry = gate.is_paused();
    let epoch_after_expiry = gate.resume_baseline_epoch();
    assert!(!paused_after_expiry);
    assert!(
        !tracker.on_stream_event(paused_after_expiry, epoch_after_expiry, || {
            Some("timed-pause-secret")
        }),
        "timed pause expiration must advance epoch before tracker check"
    );
}

#[test]
fn wayland_watch_probe_classifier_distinguishes_empty_clipboard_from_restricted_compositor() {
    assert_eq!(
        classify_wayland_watch_probe(false, true, true, ""),
        ClipboardWatchMode::Unavailable
    );
    assert_eq!(
        classify_wayland_watch_probe(true, false, false, ""),
        ClipboardWatchMode::Unavailable
    );
    assert_eq!(
        classify_wayland_watch_probe(true, true, true, ""),
        ClipboardWatchMode::WaylandDataControlEventStream
    );
    assert_eq!(
        classify_wayland_watch_probe(true, true, false, "Nothing is copied\n"),
        ClipboardWatchMode::WaylandDataControlEventStream
    );
    assert_eq!(
        classify_wayland_watch_probe_with_stream(true, true, false, true, ""),
        ClipboardWatchMode::WaylandDataControlPolling
    );
    assert_eq!(
        classify_wayland_watch_probe(
            true,
            true,
            false,
            "Compositor does not support wlr-data-control-unstable-v1\n"
        ),
        ClipboardWatchMode::WaylandCompositorRestricted
    );
    assert_eq!(
        classify_wayland_watch_probe(
            true,
            true,
            false,
            "Compositor does not support ext_data_control_manager_v1\n"
        ),
        ClipboardWatchMode::WaylandCompositorRestricted
    );
}

#[test]
fn wayland_clipboard_contract_throttle_and_baseline_resync_match_spec() {
    let backend = LinuxWaylandClipboardBackend::new();
    assert_eq!(backend.sequence_number(), None);
    assert!(!backend.has_confidential_marker());
    assert_eq!(backend.native_png_format_name(), "image/png");
    assert!(!backend.check_native_png_format_before_read());
    assert!(!backend.prefer_windows_multi_format_png_write());

    let mut throttle = WaylandImagePollThrottle::default();
    assert!(throttle.should_probe_image_now());
    throttle.record_image_unchanged();
    assert!(throttle.should_probe_image_now());
    throttle.record_image_unchanged();
    assert!(!throttle.should_probe_image_now());

    let gate = CaptureGate::from_config(&AppConfig::default());
    let epoch_before = gate.resume_baseline_epoch();
    gate.pause_indefinitely();
    gate.resume();
    let epoch_after = gate.resume_baseline_epoch();
    assert!(should_resync_wayland_baseline(
        false,
        epoch_before,
        epoch_after
    ));

    let secret_formats = vec![
        "text/plain;charset=utf-8".to_owned(),
        LINUX_CONFIDENTIAL_TARGET_NAMES[0].to_owned(),
    ];
    // Out-of-the-box default configuration blocks confidential password-manager markers.
    assert!(gate.should_skip_capture_with_os_marker(
        None,
        None,
        None,
        &secret_formats,
        backend.has_confidential_marker(),
    ));

    let mut opted_out_cfg = AppConfig::default();
    opted_out_cfg.portable.ignore_confidential_clipboard = false;
    let opted_out_gate = CaptureGate::from_config(&opted_out_cfg);
    assert!(!opted_out_gate.should_skip_capture_with_os_marker(
        None,
        None,
        None,
        &secret_formats,
        backend.has_confidential_marker(),
    ));
}

#[test]
fn counterexample_wl_clipboard_v2_3_sensitive_flag_and_clipboard_state_handling() {
    let v23_help =
        "Options:\n  -t, --type mime/type\n  --sensitive  hint clipboard managers not to persist\n";
    let v22_help = "Options:\n  -t, --type mime/type\n  -c, --clear  clear clipboard\n";
    assert!(wl_copy_help_supports_sensitive(v23_help));
    assert!(!wl_copy_help_supports_sensitive(v22_help));
    assert!(!wl_copy_help_supports_sensitive("--sensitive-other"));
    assert_eq!(
        build_wl_copy_args("text/plain;charset=utf-8", true, true),
        vec!["--sensitive", "--type", "text/plain;charset=utf-8"]
    );
    assert_eq!(
        build_wl_copy_args("text/plain;charset=utf-8", true, false),
        vec!["--type", "text/plain;charset=utf-8"]
    );
    assert_eq!(
        build_wl_copy_args("text/plain;charset=utf-8", false, true),
        vec!["--type", "text/plain;charset=utf-8"]
    );
    assert_eq!(
        parse_wayland_watch_event_state("nil\n"),
        WaylandWatchEventState::Empty
    );
    assert_eq!(
        parse_wayland_watch_event_state("CLEAR\r\n"),
        WaylandWatchEventState::Empty
    );
    assert_eq!(
        parse_wayland_watch_event_state("sensitive\n"),
        WaylandWatchEventState::Sensitive
    );
    assert_eq!(
        parse_wayland_watch_event_state("data\n"),
        WaylandWatchEventState::Data
    );
    assert_eq!(
        parse_wayland_watch_event_state("cbx\n"),
        WaylandWatchEventState::Data
    );
    assert!(!should_probe_wayland_watch_event(
        WaylandWatchEventState::Empty,
        false
    ));
    assert!(!should_probe_wayland_watch_event(
        WaylandWatchEventState::Sensitive,
        true
    ));
    assert!(should_probe_wayland_watch_event(
        WaylandWatchEventState::Sensitive,
        false
    ));
    assert!(should_probe_wayland_watch_event(
        WaylandWatchEventState::Data,
        true
    ));
}

#[test]
fn property_wayland_watch_state_short_circuits_empty_and_opted_in_sensitive_events() {
    let states = [
        WaylandWatchEventState::Data,
        WaylandWatchEventState::Empty,
        WaylandWatchEventState::Sensitive,
    ];
    for state in states {
        for check_conf in [false, true] {
            let should_probe = should_probe_wayland_watch_event(state, check_conf);
            assert_eq!(
                should_probe,
                state == WaylandWatchEventState::Data
                    || (state == WaylandWatchEventState::Sensitive && !check_conf)
            );
            let mut tracker = WaylandWatchStreamTracker::new_active(Some("prev"), 0);
            let mut probed = false;
            let captured = tracker.on_stream_event(false, 0, || {
                if !should_probe {
                    return None;
                }
                probed = true;
                Some("next")
            });
            assert_eq!(probed, should_probe);
            assert_eq!(captured, should_probe);
        }
    }
}

#[test]
fn counterexample_wayland_watch_priority_orders_native_gnome_portal_and_restricted() {
    assert_eq!(
        resolve_wayland_watch_mode_priority(
            true,
            false,
            true,
            true,
            ClipboardWatchMode::Unavailable
        ),
        ClipboardWatchMode::WaylandDataControlEventStream
    );
    assert_eq!(
        resolve_wayland_watch_mode_priority(
            false,
            true,
            true,
            true,
            ClipboardWatchMode::WaylandCompositorRestricted
        ),
        ClipboardWatchMode::WaylandGnomeShellBridge
    );
    assert_eq!(
        resolve_wayland_watch_mode_priority(
            false,
            true,
            false,
            true,
            ClipboardWatchMode::WaylandCompositorRestricted
        ),
        ClipboardWatchMode::WaylandPortalClipboard
    );
    assert_eq!(
        resolve_wayland_watch_mode_priority(
            false,
            true,
            false,
            false,
            ClipboardWatchMode::WaylandCompositorRestricted
        ),
        ClipboardWatchMode::WaylandCompositorRestricted
    );
}
