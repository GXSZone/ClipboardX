//! Shared zero-border Bento subcards, section headers, segmented tracks, keycaps,
//! type badges, responsive action dock buttons, and parameterized seamless list rows.
//!
//! Centralizes every reusable control across the dual-pane history panel, slim quick-paste
//! window, account vault, and nine-page settings center so cross-view geometry and tokens
//! stay strictly consistent.

use cbx_model::{BadgeTone, DsRadius, DsType, LayoutSpec, ThemeTokens};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, Hsla, KeyDownEvent, MouseButton, Role,
    SharedString, Stateful, Styled, Toggled, Window, div, px,
};

use crate::assets::{AppIcon, KitIcon, app_icon, kit_icon};
use crate::controls::{
    SegmentClickHandler, reset_blind_drag_click_guard, scaled_toggle_track, spx,
    was_blind_drag_consumed,
};
use crate::theme::{ThemePalette, inter_font_family, wcag_contrast_ratio};

/// Visual tier for a settings card title/subtitle stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsTitleStyle {
    /// Standard preference card (`11.5px Medium` title + `10.0px Normal` subtitle).
    Card,
    /// Emphasized feature or status card (`12.0px Semibold` title + `10.0px Normal` subtitle).
    Feature,
}

/// Scaled metrics produced by [`SettingsTypography::scaled_card_metrics`] and consumed
/// directly by settings card widgets so rendered geometry matches tested invariants.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScaledSettingsCardMetrics {
    pub title_px: f32,
    pub title_lh: f32,
    pub title_weight: FontWeight,
    pub subtitle_px: f32,
    pub subtitle_lh: f32,
    pub subtitle_weight: FontWeight,
    pub title_subtitle_gap: f32,
    pub card_pad_y: f32,
}

/// WCAG contrast summary for settings typography rendered on card and island surfaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SettingsReadabilityReport {
    pub title_on_subcard_contrast: f64,
    pub subtitle_on_subcard_contrast: f64,
    pub title_on_surface_contrast: f64,
    pub subtitle_on_surface_contrast: f64,
    pub section_head_on_surface_contrast: f64,
}

impl SettingsReadabilityReport {
    /// Returns `true` when every settings text tier meets WCAG AA (`>= 4.5:1`)
    /// while preserving a clear luminance hierarchy between titles and subtitles.
    #[must_use]
    pub fn meets_wcag_aa(&self) -> bool {
        let min = SettingsTypography::MIN_SUBTITLE_CONTRAST;
        self.title_on_subcard_contrast >= min
            && self.subtitle_on_subcard_contrast >= min
            && self.title_on_surface_contrast >= min
            && self.subtitle_on_surface_contrast >= min
            && self.section_head_on_surface_contrast >= min
            && self.title_on_subcard_contrast > self.subtitle_on_subcard_contrast
            && self.title_on_surface_contrast > self.subtitle_on_surface_contrast
    }
}

/// Single source of truth for typography, vertical rhythm, and readability thresholds
/// across the nine-page settings center and shared Bento preference cards.
///
/// Sizes and weights are calibrated so CJK and Latin glyphs stay crisp on Windows
/// DirectWrite, macOS CoreText, and Linux FreeType without small-size bold inflation
/// or low-contrast faint subtitles.
pub struct SettingsTypography;

impl SettingsTypography {
    /// Page header main title (`15.0 / 21.0`, semibold).
    pub const PAGE_TITLE_PX: f32 = 15.0;
    pub const PAGE_TITLE_LH: f32 = 21.0;
    pub const PAGE_TITLE_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

    /// Page header explanatory subtitle (`10.5 / 15.0`, normal, `text_tertiary`).
    pub const PAGE_SUBTITLE_PX: f32 = 10.5;
    pub const PAGE_SUBTITLE_LH: f32 = 15.0;

    /// Sidebar navigation item typography and hit height (`11.5 / 15.5`, `h=28`).
    pub const NAV_ITEM_PX: f32 = 11.5;
    pub const NAV_ITEM_LH: f32 = 15.5;
    pub const NAV_ITEM_HEIGHT: f32 = 28.0;

    /// Section heading inside `ContentIsland` (`11.0 / 15.5`, semibold).
    pub const SECTION_HEAD_PX: f32 = 11.0;
    pub const SECTION_HEAD_LH: f32 = 15.5;
    pub const SECTION_HEAD_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

    /// Emphasized status/feature card headline (`12.0 / 17.0`, semibold).
    pub const FEATURE_TITLE_PX: f32 = 12.0;
    pub const FEATURE_TITLE_LH: f32 = 17.0;
    pub const FEATURE_TITLE_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

    /// Standard Bento preference card title (`11.5 / 16.0`, medium).
    pub const CARD_TITLE_PX: f32 = 11.5;
    pub const CARD_TITLE_LH: f32 = 16.0;
    pub const CARD_TITLE_WEIGHT: FontWeight = FontWeight::MEDIUM;

    /// Standard Bento preference card explanatory subtitle (`10.0 / 14.5`, normal).
    pub const CARD_SUBTITLE_PX: f32 = 10.0;
    pub const CARD_SUBTITLE_LH: f32 = 14.5;
    pub const CARD_SUBTITLE_WEIGHT: FontWeight = FontWeight::NORMAL;

    /// Vertical separation between a card title and its subtitle (`3.0px`).
    pub const TITLE_SUBTITLE_GAP: f32 = 3.0;

    /// Vertical padding for standard Bento switch and horizontal preference cards (`10.0px`).
    pub const CARD_PAD_Y: f32 = 10.0;

    /// Compact and full-width segmented control labels inside settings cards.
    pub const SEGMENT_COMPACT_PX: f32 = 10.0;
    pub const SEGMENT_COMPACT_LH: f32 = 13.5;
    pub const SEGMENT_FULL_PX: f32 = 10.2;
    pub const SEGMENT_FULL_LH: f32 = 14.0;

    /// Action button, inline status banner, and input control typography (`10.0 / 14.0`).
    pub const CONTROL_LABEL_PX: f32 = 10.0;
    pub const CONTROL_LABEL_LH: f32 = 14.0;

    /// Compact inline metadata and empty-state hint typography (`9.8 / 13.8`).
    pub const HINT_PX: f32 = 9.8;
    pub const HINT_LH: f32 = 13.8;

    /// Compact badge pill and header accessory button typography (`9.5 / 13.0`).
    pub const BADGE_PX: f32 = 9.5;
    pub const BADGE_LH: f32 = 13.0;

    /// Minimum WCAG 2.1 contrast ratio required for readable settings subtitles.
    pub const MIN_SUBTITLE_CONTRAST: f64 = 4.5;

    /// Minimum line-height to font-size ratio across settings text tiers.
    pub const MIN_LINE_HEIGHT_RATIO: f32 = 1.32;

    /// Resolves half-pixel-aligned scaled metrics for a settings card title/subtitle block.
    #[must_use]
    pub fn scaled_card_metrics(
        style: SettingsTitleStyle,
        ui_scale: f32,
    ) -> ScaledSettingsCardMetrics {
        let (raw_title_px, raw_title_lh, title_weight) = match style {
            SettingsTitleStyle::Card => (
                Self::CARD_TITLE_PX,
                Self::CARD_TITLE_LH,
                Self::CARD_TITLE_WEIGHT,
            ),
            SettingsTitleStyle::Feature => (
                Self::FEATURE_TITLE_PX,
                Self::FEATURE_TITLE_LH,
                Self::FEATURE_TITLE_WEIGHT,
            ),
        };
        ScaledSettingsCardMetrics {
            title_px: spx(ui_scale, raw_title_px),
            title_lh: spx(ui_scale, raw_title_lh),
            title_weight,
            subtitle_px: spx(ui_scale, Self::CARD_SUBTITLE_PX),
            subtitle_lh: spx(ui_scale, Self::CARD_SUBTITLE_LH),
            subtitle_weight: Self::CARD_SUBTITLE_WEIGHT,
            title_subtitle_gap: spx(ui_scale, Self::TITLE_SUBTITLE_GAP),
            card_pad_y: spx(ui_scale, Self::CARD_PAD_Y),
        }
    }

    /// Evaluates WCAG contrast ratios for settings titles, subtitles, and section headings
    /// against both card (`bg_subcard`) and island (`bg_surface`) backgrounds.
    #[must_use]
    pub fn validate_theme_readability(tokens: &ThemeTokens) -> SettingsReadabilityReport {
        SettingsReadabilityReport {
            title_on_subcard_contrast: tokens.text_primary.contrast_ratio(tokens.bg_subcard),
            subtitle_on_subcard_contrast: tokens.text_tertiary.contrast_ratio(tokens.bg_subcard),
            title_on_surface_contrast: tokens.text_primary.contrast_ratio(tokens.bg_surface),
            subtitle_on_surface_contrast: tokens.text_tertiary.contrast_ratio(tokens.bg_surface),
            section_head_on_surface_contrast: tokens
                .text_secondary
                .contrast_ratio(tokens.bg_surface),
        }
    }
}

/// Section heading inside a `ContentIsland`, featuring a `3x11 r=1.5` accent vertical bar
/// on the left (`11.0px Semibold`) and an optional right-aligned accessory node.
pub fn sec_head(
    label: &str,
    right: Option<AnyElement>,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 8.0)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(spx(ui_scale, 6.0)))
                .child(
                    div()
                        .w(px(spx(ui_scale, 3.0)))
                        .h(px(spx(ui_scale, 11.0)))
                        .rounded(px(spx(ui_scale, 1.5)))
                        .bg(palette.accent_blue)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .text_size(px(spx(ui_scale, SettingsTypography::SECTION_HEAD_PX)))
                        .line_height(px(spx(ui_scale, SettingsTypography::SECTION_HEAD_LH)))
                        .font_weight(SettingsTypography::SECTION_HEAD_WEIGHT)
                        .text_color(palette.text_secondary)
                        .child(label.to_owned()),
                ),
        )
        .when_some(right, |el, node| el.child(node))
        .into_any_element()
}

/// Zero-border Bento subcard container (`bg_subcard`, default `r=10`) placed inside an `L1` island.
pub fn bento_subcard(
    pad_y: f32,
    pad_x: f32,
    gap: f32,
    radius: f32,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Div {
    div()
        .w_full()
        .rounded(px(spx(ui_scale, radius)))
        .bg(palette.bg_subcard)
        .py(px(spx(ui_scale, pad_y)))
        .px(px(spx(ui_scale, pad_x)))
        .flex()
        .flex_col()
        .gap(px(spx(ui_scale, gap)))
}

/// Shared activation callback used by mouse, keyboard, and accessibility paths of
/// [`bento_switch_card`].
type SwitchActivateCallback = std::rc::Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Bento toggle preference card (`r=10`, `bg_subcard`, `p=[10, 11, 10, 12]`, `30x17` green/slate switch).
#[expect(
    clippy::too_many_arguments,
    reason = "preference card binds identity, bilingual labels, state flags, scale, theme, and click callback"
)]
pub fn bento_switch_card(
    id: impl Into<ElementId>,
    label: &str,
    sublabel: &str,
    enabled: bool,
    disabled: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let m = SettingsTypography::scaled_card_metrics(SettingsTitleStyle::Card, ui_scale);
    let eid: ElementId = id.into();
    let debug_eid = eid.clone();
    let label_text = label.to_owned();
    let sublabel_text = sublabel.to_owned();
    // Share one callback across mouse clicks, Enter/Space key activation and the accessibility
    // `Click` action so assistive technology and keyboard users drive the same toggle path.
    let on_activate: SwitchActivateCallback = std::rc::Rc::new(on_click);
    let on_click_for_mouse = std::rc::Rc::clone(&on_activate);
    let on_click_for_key = std::rc::Rc::clone(&on_activate);
    let on_click_for_a11y = std::rc::Rc::clone(&on_activate);
    div()
        .id(eid)
        .debug_selector(move || debug_eid.to_string())
        .role(Role::Switch)
        .aria_label(label_text)
        .aria_toggled(if enabled {
            Toggled::True
        } else {
            Toggled::False
        })
        .when(!sublabel.is_empty(), |el| {
            el.aria_description(sublabel_text)
        })
        .when(!disabled, |el| {
            el.focusable()
                .tab_index(0)
                .focus(|style| style.border_1().border_color(palette.accent_blue))
        })
        .when(!disabled, |el| el.cursor_pointer())
        .when(disabled, |el| el.opacity(0.52))
        .w_full()
        .rounded(px(spx(ui_scale, LayoutSpec::SETTINGS_CARD_RADIUS)))
        .bg(palette.bg_subcard)
        .when(!disabled, |el| el.hover(|s| s.bg(palette.accent_blue_soft)))
        .pt(px(m.card_pad_y))
        .pb(px(m.card_pad_y))
        .pl(px(spx(ui_scale, 12.0)))
        .pr(px(spx(ui_scale, 11.0)))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(spx(ui_scale, 10.0)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !disabled && !was_blind_drag_consumed() {
                on_click_for_mouse(ev, win, cx);
            }
        })
        .on_key_down(move |ev: &KeyDownEvent, win, cx| {
            let key = ev.keystroke.key.as_str();
            if !disabled && !ev.keystroke.modifiers.modified() && (key == "enter" || key == "space")
            {
                cx.stop_propagation();
                on_click_for_key(&ClickEvent::default(), win, cx);
            }
        })
        .on_a11y_action(gpui_kit::accesskit::Action::Click, move |_, win, cx| {
            if !disabled {
                on_click_for_a11y(&ClickEvent::default(), win, cx);
            }
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(m.title_subtitle_gap))
                .child(
                    div()
                        .text_size(px(m.title_px))
                        .line_height(px(m.title_lh))
                        .font_weight(m.title_weight)
                        .text_color(palette.text_primary)
                        .truncate()
                        .child(label.to_owned()),
                )
                .when(!sublabel.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(m.subtitle_px))
                            .line_height(px(m.subtitle_lh))
                            .font_weight(m.subtitle_weight)
                            .text_color(palette.text_tertiary)
                            .child(sublabel.to_owned()),
                    )
                }),
        )
        .child(scaled_toggle_track(enabled, ui_scale, palette))
        .into_any_element()
}

/// Configuration for [`segmented_track_bar`].
#[derive(Clone, Copy, Debug)]
pub struct SegmentedTrackSpec {
    pub track_radius: f32,
    pub pill_radius: f32,
    pub track_pad: f32,
    pub pill_pad_y: f32,
    pub pill_pad_x: f32,
    pub gap: f32,
    pub font_px: f32,
    pub line_px: f32,
    pub equal_width: bool,
    pub ui_scale: f32,
}

impl SegmentedTrackSpec {
    /// Standard compact settings segmented control (`r=7`, pill `r=5.5`, `10.0px`).
    pub const fn settings_compact(ui_scale: f32) -> Self {
        Self {
            track_radius: 7.0,
            pill_radius: 5.5,
            track_pad: 2.0,
            pill_pad_y: 4.0,
            pill_pad_x: 9.5,
            gap: 2.0,
            font_px: SettingsTypography::SEGMENT_COMPACT_PX,
            line_px: SettingsTypography::SEGMENT_COMPACT_LH,
            equal_width: false,
            ui_scale,
        }
    }

    /// Full-width equal-columns segmented bar inside a card (`r=7`, pill `r=5.5`, `10.2px`).
    pub const fn settings_full_width(ui_scale: f32) -> Self {
        Self {
            equal_width: true,
            font_px: SettingsTypography::SEGMENT_FULL_PX,
            line_px: SettingsTypography::SEGMENT_FULL_LH,
            ..Self::settings_compact(ui_scale)
        }
    }
}

/// Shared zero-border segmented track (`bg_surface` track + `bg_subcard` active pill with
/// subtle `blur=2` elevation shadow and `accent_blue_ink` active label).
pub fn segmented_track_bar(
    id_prefix: &str,
    spec: SegmentedTrackSpec,
    bold_weight: FontWeight,
    items: Vec<(String, bool, SegmentClickHandler)>,
    palette: &ThemePalette,
) -> AnyElement {
    let s = spec.ui_scale;
    let active_weight = if spx(s, spec.font_px) < 11.0 {
        FontWeight::MEDIUM
    } else {
        bold_weight
    };
    let track_debug_id = id_prefix.to_owned();
    let pill_shadows = palette.segmented_pill_shadows();
    div()
        .debug_selector(move || track_debug_id.clone())
        .when(spec.equal_width, |el| el.w_full())
        .rounded(px(spx(s, spec.track_radius)))
        .bg(palette.bg_surface)
        .p(px(spx(s, spec.track_pad)))
        .flex()
        .items_center()
        .gap(px(spx(s, spec.gap)))
        .children(
            items
                .into_iter()
                .enumerate()
                .map(move |(idx, (label, active, cb))| {
                    let pill_shadows = pill_shadows.clone();
                    let pill_id = SharedString::from(format!("{id_prefix}-{idx}"));
                    let pill_debug_id = pill_id.clone();
                    div()
                        .id(pill_id)
                        .debug_selector(move || pill_debug_id.to_string())
                        .cursor_pointer()
                        .when(spec.equal_width, |el| el.flex_1())
                        .py(px(spx(s, spec.pill_pad_y)))
                        .px(px(spx(s, spec.pill_pad_x)))
                        .rounded(px(spx(s, spec.pill_radius)))
                        .bg(if active {
                            palette.bg_subcard
                        } else {
                            gpui_kit::transparent_black()
                        })
                        .when(active, |el| el.shadow(pill_shadows))
                        .hover(|st| if active { st } else { st.bg(palette.bg_hover) })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(px(spx(s, spec.font_px)))
                        .line_height(px(spx(s, spec.line_px)))
                        .font_weight(if active {
                            active_weight
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active {
                            palette.accent_blue_ink
                        } else {
                            palette.text_tertiary
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            reset_blind_drag_click_guard();
                            cx.stop_propagation();
                        })
                        .on_click(move |ev, win, cx| {
                            if !was_blind_drag_consumed() {
                                cb(ev, win, cx);
                            }
                        })
                        .child(label)
                }),
        )
        .into_any_element()
}

/// Shared `26x26 r=7` close button for the settings center header and modal headers.
pub fn settings_close_button(
    id: impl Into<ElementId>,
    ui_scale: f32,
    on_island: bool,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let base_bg = if on_island {
        palette.bg_subcard
    } else {
        palette.bg_recessed
    };
    div()
        .id(id)
        .cursor_pointer()
        .size(px(spx(ui_scale, LayoutSpec::SETTINGS_CLOSE_BTN_SIZE)))
        .rounded(px(spx(ui_scale, LayoutSpec::SETTINGS_CLOSE_BTN_RADIUS)))
        .bg(base_bg)
        .hover(|s| s.bg(palette.bg_control_secondary))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(app_icon(
            AppIcon::Close,
            spx(ui_scale, 11.5),
            palette.text_muted,
        ))
        .into_any_element()
}

/// Visual tone for [`keycap_pill`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeycapTone {
    /// Standard search / footer / hover keycap (`#E5EAF2`, text `#64748B`).
    Default,
    /// Quiet resting list-row keycap (`#F1F5F9`, text `#64748B`).
    Muted,
    /// Selected list-row / primary menu item `↵` keycap (`#D6E6FF`, text `#2563EB`).
    Selected,
    /// Compact `31px` selected `↵` keycap (`#2563EB`, text `#FFFFFF`).
    SolidBlue,
}

/// Compact `r=4` keyboard shortcut keycap badge rendered in `Inter`.
pub fn keycap_pill(
    label: &str,
    tone: KeycapTone,
    font_px: f32,
    ui_scale: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let (bg, fg, weight) = match tone {
        KeycapTone::Default => (
            palette.bg_keycap,
            palette.text_secondary,
            FontWeight::MEDIUM,
        ),
        KeycapTone::Muted => (
            palette.bg_keycap,
            palette.text_secondary,
            FontWeight::MEDIUM,
        ),
        KeycapTone::Selected => (
            palette.bg_selected_keycap,
            palette.accent_blue_ink,
            FontWeight::MEDIUM,
        ),
        KeycapTone::SolidBlue => (
            palette.accent_blue,
            palette.accent_on_primary,
            FontWeight::SEMIBOLD,
        ),
    };
    div()
        .rounded(px(spx(ui_scale, DsRadius::KEYCAP)))
        .bg(bg)
        .py(px(spx(ui_scale, 2.0)))
        .px(px(spx(ui_scale, 4.0)))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .font_family(inter_font_family())
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 3.0)))
        .font_weight(weight)
        .text_color(fg)
        .child(label.to_owned())
        .into_any_element()
}

/// Resolves `(bg, fg)` for the `14px` inline secondary-line [`micro_type_tag`].
///
/// Preserves low-saturation Bento semantics so distinct content types (links, code, images,
/// credentials, secrets) remain pre-attentively scannable while plain text stays neutral. When
/// `elevated` is true (active/selected blue-tinted row), neutral and blue tags lift onto
/// `bg_subcard` so the pill never blends into the row fill.
pub fn micro_type_tag_colors(
    tone: BadgeTone,
    elevated: bool,
    palette: &ThemePalette,
) -> (Hsla, Hsla) {
    let lifted_neutral_bg = if elevated {
        palette.bg_subcard
    } else {
        palette.bg_recessed
    };
    let accessible = |bg: Hsla, preferred: Hsla| {
        if wcag_contrast_ratio(bg, preferred) >= 4.5 {
            preferred
        } else {
            palette.text_primary
        }
    };
    match tone {
        BadgeTone::Slate => (
            lifted_neutral_bg,
            accessible(lifted_neutral_bg, palette.text_muted),
        ),
        BadgeTone::Ink => (lifted_neutral_bg, palette.text_secondary),
        BadgeTone::Blue => {
            let bg = if elevated {
                palette.bg_subcard
            } else {
                palette.accent_blue_soft
            };
            (bg, accessible(bg, palette.accent_blue_ink))
        }
        BadgeTone::Green => {
            let bg = palette.accent_green_soft;
            (bg, accessible(bg, palette.accent_green_ink))
        }
        BadgeTone::Purple => {
            let bg = palette.accent_purple_soft;
            (bg, accessible(bg, palette.accent_purple_ink))
        }
        BadgeTone::Amber => {
            let bg = palette.accent_amber_soft;
            (bg, accessible(bg, palette.accent_amber_ink))
        }
        BadgeTone::Red => {
            let bg = palette.accent_red_soft;
            (bg, accessible(bg, palette.accent_red_ink))
        }
    }
}

/// Inline `14px` semantic type micro-tag (`r=4, px=4, 9/12 Medium`) placed at the start of a list
/// row's secondary metadata line.
pub fn micro_type_tag(
    label: &str,
    tone: BadgeTone,
    elevated: bool,
    swatch: Option<Hsla>,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Div {
    let (bg, fg) = micro_type_tag_colors(tone, elevated, palette);
    let is_ascii = label.is_ascii();
    let tag = div()
        .h(px(spx(ui_scale, 14.0)))
        .px(px(spx(ui_scale, 4.0)))
        .rounded(px(spx(ui_scale, DsRadius::KEYCAP)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 3.0)))
        .flex_shrink_0()
        .when(is_ascii, |el| el.font_family(inter_font_family()))
        .text_size(px(spx(ui_scale, DsType::MICRO_PX)))
        .line_height(px(spx(ui_scale, DsType::MICRO_LH)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg);

    match swatch {
        Some(color) => tag
            .child(
                div()
                    .size(px(spx(ui_scale, 7.0)))
                    .rounded_full()
                    .bg(color)
                    .flex_shrink_0(),
            )
            .child(label.to_owned()),
        None => tag.child(label.to_owned()),
    }
}

/// Vector `Icon/Enter` keycap badge (`19.5x15.0, r=4`) matching the active list-row
/// and primary context-menu return indicator.
pub fn enter_keycap_pill(tone: KeycapTone, ui_scale: f32, palette: &ThemePalette) -> AnyElement {
    let (bg, fg) = match tone {
        KeycapTone::Default => (palette.bg_keycap, palette.text_muted),
        KeycapTone::Muted => (palette.bg_keycap, palette.text_muted),
        KeycapTone::Selected => (palette.bg_selected_keycap, palette.accent_blue_ink),
        KeycapTone::SolidBlue => (palette.accent_blue, palette.accent_on_primary),
    };
    div()
        .w(px(spx(ui_scale, 19.5)))
        .h(px(spx(ui_scale, 15.0)))
        .rounded(px(spx(ui_scale, 4.0)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(kit_icon(KitIcon::CornerDownLeft, spx(ui_scale, 9.5), fg))
        .into_any_element()
}

/// Semantic colored badge tile (`26x26 r=7` on list rows, `36x36 r=10` on vault detail header).
pub fn type_badge_tile(
    label: &str,
    tone: BadgeTone,
    size_px: f32,
    radius_px: f32,
    font_px: f32,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Div {
    let (bg, fg) = palette.classic_badge_tile_colors(tone);
    div()
        .size(px(spx(ui_scale, size_px)))
        .rounded(px(spx(ui_scale, radius_px)))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .font_family(inter_font_family())
        .text_size(px(spx(ui_scale, font_px)))
        .line_height(px(spx(ui_scale, font_px + 2.5)))
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .child(label.to_owned())
}

/// Responsive breakpoint tier for the right-island bottom Action Dock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionDockTier {
    /// Right pane `< 380px`: primary CTA + `30x30` icon-only secondary buttons.
    Compact,
    /// Right pane `380..520px` (default `700x440` window): primary CTA + 1 labeled secondary + `30x30` icons.
    Standard,
    /// Right pane `>= 520px` (stretched wide window): secondary actions expand text labels.
    Wide,
}

impl ActionDockTier {
    pub fn from_right_pane_width(right_w_logical: f32, ui_scale: f32) -> Self {
        let normalized = right_w_logical / ui_scale.max(0.5);
        if normalized < LayoutSpec::ACTION_DOCK_TIER_COMPACT_MAX {
            Self::Compact
        } else if normalized >= LayoutSpec::ACTION_DOCK_TIER_WIDE_MIN {
            Self::Wide
        } else {
            Self::Standard
        }
    }
}

/// Primary `#2563EB` CTA button (`h=26, r=7`) inside an island Action Dock.
pub fn action_dock_primary_btn(
    id: impl Into<ElementId>,
    icon: Option<AppIcon>,
    label: &str,
    ui_scale: f32,
    _bold_weight: FontWeight,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let eid: ElementId = id.into();
    let debug_eid = eid.clone();
    div()
        .id(eid)
        .debug_selector(move || debug_eid.to_string())
        .cursor_pointer()
        .h(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_HEIGHT)))
        .px(px(spx(ui_scale, 10.0)))
        .rounded(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_RADIUS)))
        .bg(palette.accent_blue)
        .hover(|s| s.opacity(0.92))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 5.0)))
        .flex_shrink_0()
        .text_size(px(spx(ui_scale, DsType::SUB_PX)))
        .line_height(px(spx(ui_scale, DsType::SUB_LH)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.accent_on_primary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .when_some(icon, |el, ic| {
            el.child(app_icon(ic, spx(ui_scale, 12.0), palette.accent_on_primary))
        })
        .child(label.to_owned())
        .into_any_element()
}

/// Secondary card-elevated (`bg_subcard` + subtle pill shadow) labeled button (`h=26, r=7`) inside an Action Dock.
pub fn action_dock_secondary_btn(
    id: impl Into<ElementId>,
    icon: Option<AnyElement>,
    label: &str,
    danger: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg) = if danger {
        (palette.accent_red_soft, palette.accent_red_ink)
    } else {
        (palette.bg_subcard, palette.text_secondary)
    };
    let shadows = palette.segmented_pill_shadows();
    let eid: ElementId = id.into();
    let debug_eid = eid.clone();
    div()
        .id(eid)
        .debug_selector(move || debug_eid.to_string())
        .cursor_pointer()
        .h(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_HEIGHT)))
        .px(px(spx(ui_scale, 10.0)))
        .rounded(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_RADIUS)))
        .bg(bg)
        .when(!danger, |el| el.shadow(shadows))
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 5.0)))
        .flex_shrink_0()
        .text_size(px(spx(ui_scale, DsType::SUB_PX)))
        .line_height(px(spx(ui_scale, DsType::SUB_LH)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .when_some(icon, |el, ic| el.child(ic))
        .child(label.to_owned())
        .into_any_element()
}

/// Soft-blue accent button (`h=26, r=7, bg=accent_blue_soft, fg=accent_blue_ink`) inside an Action Dock,
/// used for contextual workflows such as opening the text cleaning & transform popover.
pub fn action_dock_soft_btn(
    id: impl Into<ElementId>,
    icon: Option<AnyElement>,
    label: &str,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let eid: ElementId = id.into();
    let debug_eid = eid.clone();
    div()
        .id(eid)
        .debug_selector(move || debug_eid.to_string())
        .cursor_pointer()
        .h(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_HEIGHT)))
        .px(px(spx(ui_scale, 10.0)))
        .rounded(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_RADIUS)))
        .bg(palette.accent_blue_soft)
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(spx(ui_scale, 5.0)))
        .flex_shrink_0()
        .text_size(px(spx(ui_scale, DsType::SUB_PX)))
        .line_height(px(spx(ui_scale, DsType::SUB_LH)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.accent_blue_ink)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .when_some(icon, |el, ic| el.child(ic))
        .when(!label.is_empty(), |el| el.child(label.to_owned()))
        .into_any_element()
}

/// Square `26x26 r=7` card-elevated (or tinted/danger) icon button inside an Action Dock.
pub fn action_dock_icon_btn(
    id: impl Into<ElementId>,
    icon: AnyElement,
    danger: bool,
    active_tint: Option<(Hsla, Hsla)>,
    ui_scale: f32,
    palette: &ThemePalette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let is_elevated_neutral = active_tint.is_none() && !danger;
    let bg = if let Some((abg, _)) = active_tint {
        abg
    } else if danger {
        palette.accent_red_soft
    } else {
        palette.bg_subcard
    };
    let shadows = palette.segmented_pill_shadows();
    let eid: ElementId = id.into();
    let debug_eid = eid.clone();
    div()
        .id(eid)
        .debug_selector(move || debug_eid.to_string())
        .cursor_pointer()
        .size(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_HEIGHT)))
        .rounded(px(spx(ui_scale, LayoutSpec::ACTION_DOCK_RADIUS)))
        .bg(bg)
        .when(is_elevated_neutral, |el| el.shadow(shadows))
        .hover(|s| s.opacity(0.88))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_click(move |ev, win, cx| {
            if !was_blind_drag_consumed() {
                on_click(ev, win, cx);
            }
        })
        .child(icon)
        .into_any_element()
}

/// Exact per-view geometry preset for the shared `SeamlessListRow` SSOT container.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeamlessRowGeometry {
    pub base_height: f32,
    pub radius: f32,
    pub pad_top: f32,
    pub pad_right: f32,
    pub pad_bottom: f32,
    pub pad_left: f32,
    pub item_gap: f32,
    pub micro_btn_size: f32,
}

impl SeamlessRowGeometry {
    /// Dual-pane main history list row (`w=280, h=46, r=8, p=[6,8,6,10], g=8, btn=18`).
    pub const DUAL_HISTORY: Self = Self {
        base_height: LayoutSpec::LIST_ROW_HEIGHT,
        radius: LayoutSpec::LIST_ROW_RADIUS,
        pad_top: 6.0,
        pad_right: 8.0,
        pad_bottom: 6.0,
        pad_left: 10.0,
        item_gap: 8.0,
        micro_btn_size: 18.0,
    };

    /// Dual-pane account vault list row (`w=280, h=46, r=8, p=[6,8,6,10], g=8, btn=18`).
    pub const DUAL_VAULT: Self = Self {
        base_height: LayoutSpec::LIST_ROW_HEIGHT,
        ..Self::DUAL_HISTORY
    };

    /// Slim quick-paste list row (`w=280, h=46, r=8, p=[6,8,6,10], g=8, btn=18`).
    pub const SLIM_QUICK_PASTE: Self = Self {
        base_height: LayoutSpec::LIST_ROW_HEIGHT,
        ..Self::DUAL_HISTORY
    };

    /// Slim account row (`w=280, h=46, r=8, p=[6,8,6,10], g=8, btn=18`).
    pub const SLIM_ACCOUNT: Self = Self {
        base_height: LayoutSpec::LIST_ROW_HEIGHT,
        ..Self::SLIM_QUICK_PASTE
    };

    /// Compact single-line geek row (`h=31, r=7, p=[0,8,0,10], g=6, btn=18`).
    pub const COMPACT_SINGLE_31: Self = Self {
        base_height: LayoutSpec::LIST_ROW_COMPACT_SINGLE_HEIGHT,
        radius: LayoutSpec::LIST_ROW_COMPACT_RADIUS,
        pad_top: 0.0,
        pad_right: 8.0,
        pad_bottom: 0.0,
        pad_left: 10.0,
        item_gap: 6.0,
        micro_btn_size: 18.0,
    };
}

/// Constructs the shared borderless `SeamlessListRow` outer frame with exact per-view
/// geometry, zero vertical selection bar, `#E8F1FF` selected fill, and `#F3F6FA` hover fill.
pub fn seamless_list_row_shell(
    id: impl Into<ElementId>,
    geom: SeamlessRowGeometry,
    scaled_height: f32,
    selected: bool,
    hovered: bool,
    ui_scale: f32,
    palette: &ThemePalette,
) -> Stateful<Div> {
    let fill = if selected {
        palette.bg_selected
    } else if hovered {
        palette.bg_hover
    } else {
        gpui_kit::transparent_black()
    };
    let hover_bg = if selected {
        palette.bg_selected
    } else {
        palette.bg_hover
    };

    let v_pad_scale = ui_scale.min(1.0);

    div()
        .id(id)
        .w_full()
        .h(px(scaled_height))
        .rounded(px(spx(ui_scale, geom.radius)))
        .bg(fill)
        .hover(move |s| s.bg(hover_bg))
        .pt(px(spx(v_pad_scale, geom.pad_top)))
        .pr(px(spx(ui_scale, geom.pad_right)))
        .pb(px(spx(v_pad_scale, geom.pad_bottom)))
        .pl(px(spx(ui_scale, geom.pad_left)))
        .flex()
        .items_center()
        .gap(px(spx(ui_scale, geom.item_gap)))
        .cursor_pointer()
}

#[cfg(test)]
mod tests {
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
        let minimal_light = cbx_model::ThemeId::MinimalLight.tokens();
        assert!(
            minimal_light
                .text_muted
                .contrast_ratio(minimal_light.bg_surface)
                < SettingsTypography::MIN_SUBTITLE_CONTRAST
        );
        let latte = cbx_model::ThemeId::CatppuccinLatte.tokens();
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
        for id in cbx_model::ThemeId::ALL {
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
                cbx_model::MINIMAL_LIGHT_TOKENS
            } else {
                cbx_model::ONE_DARK_TOKENS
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
    fn counterexample_semantic_micro_type_tags_distinguish_non_plain_types_and_lift_on_selected_row()
     {
        let palette = ThemePalette::from_theme_id(cbx_model::ThemeId::MinimalLight);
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
        for &id in cbx_model::ThemeId::ALL {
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
        let light = ThemePalette::from_theme_id(cbx_model::ThemeId::MinimalLight);
        let dark = ThemePalette::from_theme_id(cbx_model::ThemeId::ZedOneDark);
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
}
