use super::*;

#[test]
fn action_dock_breakpoints_follow_three_tier_contract() {
    assert_eq!(
        ActionDockTier::from_right_pane_width(350.0, 1.0),
        ActionDockTier::Compact
    );
    assert_eq!(
        ActionDockTier::from_right_pane_width(422.0, 1.0),
        ActionDockTier::Standard
    );
    assert_eq!(
        ActionDockTier::from_right_pane_width(500.0, 1.0),
        ActionDockTier::Wide
    );
    // Under 125% UiScale, thresholds scale proportionally.
    assert_eq!(
        ActionDockTier::from_right_pane_width(422.0 * 1.25, 1.25),
        ActionDockTier::Standard
    );
}

#[test]
fn seamless_row_presets_match_exact_per_frame_heights() {
    assert_eq!(SeamlessRowGeometry::DUAL_HISTORY.base_height, 46.0);
    assert_eq!(SeamlessRowGeometry::DUAL_HISTORY.pad_left, 10.0);
    assert_eq!(SeamlessRowGeometry::DUAL_HISTORY.pad_right, 8.0);
    assert_eq!(SeamlessRowGeometry::DUAL_HISTORY.micro_btn_size, 18.0);
    assert_eq!(SeamlessRowGeometry::DUAL_VAULT.base_height, 46.0);
    assert_eq!(SeamlessRowGeometry::SLIM_QUICK_PASTE.base_height, 46.0);
    assert_eq!(SeamlessRowGeometry::SLIM_QUICK_PASTE.micro_btn_size, 18.0);
    assert_eq!(
        SeamlessRowGeometry::SLIM_QUICK_PASTE,
        SeamlessRowGeometry::DUAL_HISTORY
    );
    assert_eq!(SeamlessRowGeometry::SLIM_ACCOUNT.base_height, 46.0);
    assert_eq!(SeamlessRowGeometry::COMPACT_SINGLE_31.base_height, 31.0);
    assert_eq!(SeamlessRowGeometry::COMPACT_SINGLE_31.radius, 7.0);
}

#[test]
fn counterexample_settings_card_typography_rejects_blurry_small_bold_and_faint_subtitles() {
    let card = SettingsTypography::scaled_card_metrics(SettingsTitleStyle::Card, 1.0);
    assert!(
        card.title_px >= 11.5,
        "card titles below 11.5px blur CJK strokes on 100% DPI: got {}",
        card.title_px
    );
    assert_eq!(
        card.title_weight,
        FontWeight::MEDIUM,
        "standard card titles must stay Medium to prevent small-size synthetic bold blur"
    );
    assert!(
        card.subtitle_px >= 10.0,
        "explanatory subtitles below 10.0px fail pixel-grid alignment: got {}",
        card.subtitle_px
    );
    assert!(
        card.title_subtitle_gap >= 3.0,
        "title-to-subtitle vertical gap must be at least 3.0px: got {}",
        card.title_subtitle_gap
    );
    assert!(
        card.card_pad_y >= 10.0,
        "card vertical padding must be at least 10.0px: got {}",
        card.card_pad_y
    );

    let compact_seg = SegmentedTrackSpec::settings_compact(1.0);
    let full_seg = SegmentedTrackSpec::settings_full_width(1.0);
    assert!(compact_seg.font_px >= 10.0 && compact_seg.line_px >= 13.5);
    assert!(full_seg.font_px >= 10.0 && full_seg.line_px >= 14.0);

    // Explicit historical contrast counterexamples: muted text fell below WCAG AA 4.5:1
    // on Minimal Light island and Catppuccin Latte surfaces, whereas tertiary passes.
    let minimal_light = cbx_domain::ThemeId::MinimalLight.tokens();
    assert!(
        minimal_light
            .text_muted
            .contrast_ratio(minimal_light.bg_surface)
            < SettingsTypography::MIN_SUBTITLE_CONTRAST
    );
    let latte = cbx_domain::ThemeId::CatppuccinLatte.tokens();
    assert!(
        latte.text_muted.contrast_ratio(latte.bg_subcard)
            < SettingsTypography::MIN_SUBTITLE_CONTRAST
    );
    assert!(
        SettingsTypography::validate_theme_readability(&minimal_light).meets_wcag_aa(),
        "Minimal Light settings typography must pass WCAG AA"
    );
    assert!(
        SettingsTypography::validate_theme_readability(&latte).meets_wcag_aa(),
        "Catppuccin Latte settings typography must pass WCAG AA"
    );
}

#[test]
fn property_settings_typography_invariants_across_all_scales_styles_and_themes() {
    for style in [SettingsTitleStyle::Card, SettingsTitleStyle::Feature] {
        let mut prev_title_px = 0.0_f32;
        let mut prev_sub_px = 0.0_f32;
        for pct in 90..=150 {
            let scale = pct as f32 / 100.0;
            let m = SettingsTypography::scaled_card_metrics(style, scale);

            assert!(
                m.title_px > m.subtitle_px,
                "title ({}) must stay strictly larger than subtitle ({}) at scale {scale}",
                m.title_px,
                m.subtitle_px
            );
            assert!(
                m.title_lh / m.title_px >= SettingsTypography::MIN_LINE_HEIGHT_RATIO,
                "title line-height ratio too tight at scale {scale}: {}/{}",
                m.title_lh,
                m.title_px
            );
            assert!(
                m.subtitle_lh / m.subtitle_px >= SettingsTypography::MIN_LINE_HEIGHT_RATIO,
                "subtitle line-height ratio too tight at scale {scale}: {}/{}",
                m.subtitle_lh,
                m.subtitle_px
            );
            assert!(
                m.title_subtitle_gap >= spx(scale, SettingsTypography::TITLE_SUBTITLE_GAP),
                "title-subtitle gap shrunk unexpectedly at scale {scale}"
            );
            assert!(
                m.title_px >= prev_title_px && m.subtitle_px >= prev_sub_px,
                "scaled font metrics must be monotonically non-decreasing at scale {scale}"
            );
            prev_title_px = m.title_px;
            prev_sub_px = m.subtitle_px;
        }
    }

    // All built-in themes must satisfy WCAG AA with strict title > subtitle hierarchy.
    for id in cbx_domain::ThemeId::ALL {
        let report = SettingsTypography::validate_theme_readability(&id.tokens());
        assert!(
            report.meets_wcag_aa(),
            "built-in theme {id:?} failed settings readability report: {report:?}"
        );
    }

    // Deterministic PRNG sweep over light and dark custom surface + accent palettes.
    let mut seed: u64 = 0x5E77_1A65_C0DE_1234;
    let mut next_u8 = || -> u8 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((seed >> 33) & 0xFF) as u8
    };

    for idx in 0..32 {
        let is_light = idx % 2 == 0;
        let (r, g, b) = if is_light {
            // Realistic light surfaces (#E6..#FF)
            (
                230 + (next_u8() % 26),
                230 + (next_u8() % 26),
                230 + (next_u8() % 26),
            )
        } else {
            // Realistic dark surfaces (#0C..#22)
            (
                12 + (next_u8() % 23),
                12 + (next_u8() % 23),
                12 + (next_u8() % 23),
            )
        };
        let surface_hex = format!("#{r:02X}{g:02X}{b:02X}");
        let accent_hex = format!("#{:02X}{:02X}{:02X}", next_u8(), next_u8(), next_u8());
        let base = if is_light {
            cbx_domain::MINIMAL_LIGHT_TOKENS
        } else {
            cbx_domain::ONE_DARK_TOKENS
        };
        let (derived, _) =
            base.with_custom_colors(!is_light, Some(&surface_hex), Some(&accent_hex));
        let report = SettingsTypography::validate_theme_readability(&derived);
        assert!(
            report.meets_wcag_aa(),
            "custom theme ({surface_hex}, {accent_hex}) failed readability: {report:?}"
        );
    }
}

#[test]
fn counterexample_semantic_micro_type_tags_distinguish_non_plain_types_and_lift_on_selected_row() {
    let palette = ThemePalette::from_theme_id(cbx_domain::ThemeId::MinimalLight);
    let (slate_bg, slate_fg) = micro_type_tag_colors(BadgeTone::Slate, false, &palette);
    let (url_bg, url_fg) = micro_type_tag_colors(BadgeTone::Green, false, &palette);
    let (jwt_bg, jwt_fg) = micro_type_tag_colors(BadgeTone::Purple, false, &palette);
    let (code_bg, code_fg) = micro_type_tag_colors(BadgeTone::Blue, false, &palette);
    let (code_elevated_bg, code_elevated_fg) =
        micro_type_tag_colors(BadgeTone::Blue, true, &palette);

    assert_ne!(url_fg, slate_fg);
    assert_ne!(url_bg, slate_bg);
    assert_ne!(jwt_fg, slate_fg);
    assert_ne!(jwt_bg, slate_bg);
    assert_ne!(code_fg, slate_fg);
    assert_ne!(code_bg, slate_bg);
    // On a selected/hovered blue-tinted row, Blue lifts to `bg_subcard` instead of blending in.
    assert_eq!(code_elevated_bg, palette.bg_subcard);
    assert_eq!(code_elevated_fg, palette.accent_blue_ink);
}

#[test]
fn property_micro_type_tag_colors_preserve_distinct_fg_bg_across_all_themes_and_tones() {
    let tones = [
        BadgeTone::Purple,
        BadgeTone::Green,
        BadgeTone::Amber,
        BadgeTone::Blue,
        BadgeTone::Slate,
        BadgeTone::Ink,
        BadgeTone::Red,
    ];
    for &id in cbx_domain::ThemeId::ALL {
        let palette = ThemePalette::from_theme_id(id);
        for tone in tones {
            for elevated in [false, true] {
                let (bg, fg) = micro_type_tag_colors(tone, elevated, &palette);
                assert_ne!(
                    bg, fg,
                    "micro_type_tag fg and bg collapsed for theme={id:?}, tone={tone:?}, elevated={elevated}"
                );
            }
        }
    }
}

#[test]
fn counterexample_classic_badge_tile_colors_stay_vivid_and_interpolate_cleanly() {
    let light = ThemePalette::from_theme_id(cbx_domain::ThemeId::MinimalLight);
    let dark = ThemePalette::from_theme_id(cbx_domain::ThemeId::ZedOneDark);
    let mid = ThemePalette::lerp(&light, &dark, 0.5);

    for &tone in BadgeTone::ALL {
        let (l_bg, l_fg) = light.classic_badge_tile_colors(tone);
        let (d_bg, d_fg) = dark.classic_badge_tile_colors(tone);
        let (m_bg, m_fg) = mid.classic_badge_tile_colors(tone);
        assert_ne!(l_bg, l_fg);
        assert_ne!(d_bg, d_fg);
        assert_ne!(m_bg, m_fg);
        // Blue classic tiles must remain visually distinct from `bg_selected` in both polarities.
        assert_ne!(l_bg, light.bg_selected);
        assert_ne!(d_bg, dark.bg_selected);
    }
}
