//! Property-based invariants for `cbx-domain` domain types, theme color math,
//! multi-monitor display geometry, configuration clamping, and window input arbitration.

use cbx_domain::{
    AppConfig, BlindDragOrigin, GlassStyle, PlatformCapabilities, RgbColor, RoundedBox,
    WindowInputArbiter, WindowInputPhase, clamp_origin_in_work_area, logical_x100_to_phys,
    phys_to_logical_x100,
};
use proptest::prelude::*;

#[test]
fn glass_surface_alpha_spans_opaque_to_thin_film_and_clamps_overflow() {
    let mut cfg = AppConfig::default();
    assert_eq!(cfg.portable.glass_style, GlassStyle::Regular);
    assert_eq!(
        cfg.portable.glass_intensity,
        AppConfig::GLASS_INTENSITY_DEFAULT
    );
    assert!((cfg.glass_surface_alpha() - 0.49).abs() < 1e-4);

    cfg.portable.glass_intensity = 0;
    assert!((cfg.glass_surface_alpha() - 1.0).abs() < 1e-4);

    cfg.portable.glass_intensity = 100;
    assert!((cfg.glass_surface_alpha() - 0.15).abs() < 1e-4);

    cfg.portable.glass_intensity = 250;
    assert!((cfg.glass_surface_alpha() - 0.15).abs() < 1e-4);

    assert!(PlatformCapabilities::macos_cocoa(true).supports_native_window_glass());
    assert!(!PlatformCapabilities::windows_desktop().supports_native_window_glass());
    assert!(!PlatformCapabilities::linux_x11().supports_native_window_glass());
    assert!(
        !PlatformCapabilities::linux_wayland(false, cbx_domain::ClipboardWatchMode::Unavailable)
            .supports_native_window_glass()
    );
}

proptest! {
    #[test]
    fn rgb_color_format_and_parse_roundtrip_and_wcag_bounds(
        raw in 0u32..=0x00FF_FFFFu32,
        other in 0u32..=0x00FF_FFFFu32,
        t in -0.5f32..=1.5f32,
    ) {
        let color = RgbColor::from_hex(raw);
        let hex = color.to_hex_uppercase();
        prop_assert_eq!(RgbColor::parse_hex(&hex), Some(color));

        let lum = color.relative_luminance();
        prop_assert!((0.0..=1.0).contains(&lum));

        let ratio = color.contrast_ratio(RgbColor::from_hex(other));
        prop_assert!((1.0..=21.0001).contains(&ratio));

        let mixed = color.mix(RgbColor::from_hex(other), t);
        prop_assert!(mixed.to_u32() <= 0x00FF_FFFF);
    }

    #[test]
    fn app_config_scale_and_dimension_clamps_stay_finite_and_in_bounds(
        raw_scale in 0u16..=500u16,
        delta in -200i16..=200i16,
        raw_h in -5000.0f32..=5000.0f32,
        raw_slim_w in -5000.0f32..=5000.0f32,
        raw_dual_w in -5000.0f32..=5000.0f32,
        raw_hover_zoom in -100i32..=100i32,
    ) {
        let mut cfg = AppConfig::default();
        cfg.portable.ui_scale_percent = raw_scale;
        cfg.window.remembered_window_height = Some(raw_h);
        cfg.window.remembered_slim_width = Some(raw_slim_w);
        cfg.window.remembered_dual_width = Some(raw_dual_w);
        cfg.window.hover_image_zoom_steps = raw_hover_zoom;
        cfg.window.hover_text_zoom_steps = -raw_hover_zoom;

        let norm = cfg.normalized_ui_scale_percent();
        prop_assert!((AppConfig::UI_SCALE_MIN..=AppConfig::UI_SCALE_MAX).contains(&norm));

        let stepped = AppConfig::step_ui_scale(raw_scale, delta);
        prop_assert!((AppConfig::UI_SCALE_MIN..=AppConfig::UI_SCALE_MAX).contains(&stepped));

        let eff_h = cfg.effective_window_height();
        prop_assert!((AppConfig::WINDOW_HEIGHT_MIN..=AppConfig::WINDOW_HEIGHT_MAX).contains(&eff_h));

        let eff_slim = cfg.effective_slim_width();
        prop_assert!((AppConfig::SLIM_WIDTH_MIN..=AppConfig::SLIM_WIDTH_MAX).contains(&eff_slim));

        let eff_dual = cfg.effective_dual_width();
        prop_assert!((AppConfig::DUAL_WIDTH_MIN..=AppConfig::DUAL_WIDTH_MAX).contains(&eff_dual));

        let clamped_hover = AppConfig::clamp_hover_zoom_steps(raw_hover_zoom);
        prop_assert!(
            (AppConfig::HOVER_ZOOM_STEP_MIN..=AppConfig::HOVER_ZOOM_STEP_MAX)
                .contains(&clamped_hover)
        );
        cfg.window.normalize_legacy_fields();
        prop_assert!(
            (AppConfig::HOVER_ZOOM_STEP_MIN..=AppConfig::HOVER_ZOOM_STEP_MAX)
                .contains(&cfg.window.hover_image_zoom_steps)
        );
        prop_assert!(
            (AppConfig::HOVER_ZOOM_STEP_MIN..=AppConfig::HOVER_ZOOM_STEP_MAX)
                .contains(&cfg.window.hover_text_zoom_steps)
        );
    }

    #[test]
    fn dpi_and_work_area_clamping_never_underflow_or_escape_monitor(
        phys in 0i32..=16_000i32,
        dpi in 72u32..=384u32,
        wl in -3840i32..=3840i32,
        wt in -2160i32..=2160i32,
        ww in 320i32..=7680i32,
        wh in 240i32..=4320i32,
        vw in 100i32..=1200i32,
        vh in 100i32..=1000i32,
        px in -8000i32..=8000i32,
        py in -8000i32..=8000i32,
    ) {
        let logical = phys_to_logical_x100(phys, dpi);
        let back = logical_x100_to_phys(logical, dpi);
        prop_assert!((back - phys).abs() <= 2);

        let work = (wl, wt, wl + ww, wt + wh);
        let (cx, cy) = clamp_origin_in_work_area(work, vw, vh, (px, py), 8);
        for (pos, start, span, size, requested) in [(cx, wl, ww, vw, px), (cy, wt, wh, vh, py)] {
            if size > span {
                prop_assert_eq!(pos, start);
            } else {
                let padding = 8.min((span - size) / 2);
                prop_assert!(pos >= start + padding);
                prop_assert!(pos + size <= start + span - padding);
                prop_assert_eq!(pos, requested.clamp(start + padding, start + span - padding - size));
            }
        }
    }

    #[test]
    fn rounded_box_center_always_hits_and_exterior_never_hits(
        l in -1000i32..=1000i32,
        t in -1000i32..=1000i32,
        w in 4i32..=1200i32,
        h in 4i32..=1200i32,
        r in 0i32..=200i32,
    ) {
        let rbox = RoundedBox::from_rect((l, t, l + w, t + h), r);
        prop_assert!(rbox.contains_point(l + w / 2, t + h / 2, false));
        prop_assert!(!rbox.contains_point(l - 1, t + h / 2, true));
        prop_assert!(!rbox.contains_point(l + w, t + h / 2, true));
        prop_assert!(!rbox.contains_point(l + w / 2, t - 1, true));
        prop_assert!(!rbox.contains_point(l + w / 2, t + h, true));
    }

    #[test]
    fn window_input_arbiter_always_converges_to_idle_on_standby(
        ops in prop::collection::vec(0u8..7u8, 1..40),
    ) {
        let mut arbiter = WindowInputArbiter::new();
        for op in ops {
            match op {
                0 => {
                    let _ = arbiter.arm_hotkey_hold("Alt+V");
                }
                1 => {
                    let _ = arbiter.on_key_down("v");
                }
                2 => {
                    let _ = arbiter.on_key_down("a");
                }
                3 => {
                    let _ = arbiter.on_hotkey_physical_poll(false);
                }
                4 => {
                    arbiter.on_text_input_mouse_down();
                }
                5 => {
                    arbiter.on_shell_mouse_down(BlindDragOrigin {
                        window_x: 20.0,
                        window_y: 20.0,
                        screen_cursor: Some((100, 100)),
                        visual_origin: Some((80, 80)),
                        scale_factor: 1.5,
                    });
                    let _ = arbiter.on_pointer_move(true, 40.0, 40.0, Some((130, 130)));
                }
                _ => {
                    let _ = arbiter.on_pointer_up();
                }
            }
        }
        arbiter.on_window_hidden_or_standby();
        prop_assert_eq!(arbiter.phase(), WindowInputPhase::Idle);
        prop_assert!(arbiter.allows_search_focus());
        prop_assert!(!arbiter.was_blind_drag_consumed());
    }
}
