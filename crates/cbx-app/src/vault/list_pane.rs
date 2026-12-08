//! Left-pane 4-tab vault category segmented track and parameterized vault list row
//! renderer supporting compact single-line rows, slim inline autofill expansion,
//! slim resting masked rows, and dual-pane credential rows.

use std::rc::Rc;

use cbx_model::{
    LayoutSpec, ListItemStyle, UiFontScale, VaultFilterTab, VaultRowMeta, resolve_vault_monogram,
};
use cbx_platform::AutofillAction;
use cbx_ui_primitives::{
    AppIcon, KeycapTone, SeamlessRowGeometry, SegmentClickHandler, SegmentedTrackSpec,
    ThemePalette, app_icon, inter_font_family, is_blind_dragging, keycap_pill, mono_font_family,
    reset_blind_drag_click_guard, seamless_list_row_shell, segmented_track_bar, spx,
    type_badge_tile, was_blind_drag_consumed,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, MouseButton, SharedString, div, px};

use crate::platform_bridge::{primary_modifier_is_command, ui_weight_bold};

use super::{VaultEntryActionCb, VaultRowActions, normalize_ui_scale};

/// Exact row rendering configuration shared across dual-pane vault lists, slim account streams,
/// and compact single-line geek mode.
#[derive(Clone, Copy, Debug)]
pub struct VaultRowRenderSpec {
    pub ix: usize,
    pub is_active: bool,
    pub is_pointer_hovered: bool,
    pub is_slim: bool,
    pub vault_unlocked: bool,
    pub list_item_style: ListItemStyle,
    pub font_scale: UiFontScale,
    pub ui_scale: f32,
    pub primary_modifier_is_command: bool,
}

/// Renders the `h=26 r=8` 4-tab category segmented track (`All / Common / Work / Server`)
/// placed at the top of the dual-pane vault left list.
pub fn render_vault_category_tabs(
    active: VaultFilterTab,
    ui_scale: f32,
    palette: &ThemePalette,
    on_select: super::VaultFilterTabCb,
) -> AnyElement {
    let s = normalize_ui_scale(ui_scale);
    let track_spec = SegmentedTrackSpec {
        track_radius: 8.0,
        pill_radius: 6.0,
        track_pad: 3.0,
        pill_pad_y: 3.5,
        pill_pad_x: 4.0,
        gap: 2.0,
        font_px: 10.0,
        line_px: 13.0,
        equal_width: true,
        ui_scale: s,
    };

    let items: Vec<(String, bool, SegmentClickHandler)> = VaultFilterTab::ALL
        .iter()
        .copied()
        .map(|tab| {
            let label = crate::t!(tab.i18n_key()).into_owned();
            let is_selected = tab == active;
            let cb = Rc::clone(&on_select);
            let handler: SegmentClickHandler = Rc::new(move |_, _, cx| {
                cb(tab, cx);
            });
            (label, is_selected, handler)
        })
        .collect();

    div()
        .w_full()
        .h(px(spx(s, 26.0)))
        .flex_shrink_0()
        .child(segmented_track_bar(
            "vault-cat-tab",
            track_spec,
            ui_weight_bold(),
            items,
            palette,
        ))
        .into_any_element()
}

/// Resolves `(scaled_row_height, scaled_row_gap)` for a vault row under `spec`.
pub(crate) fn resolve_vault_row_metrics(spec: VaultRowRenderSpec) -> (f32, f32) {
    let s = normalize_ui_scale(spec.ui_scale);
    let font_factor = spec.font_scale.factor();
    let (base_h, base_gap) = if spec.list_item_style == ListItemStyle::CompactSingleLine {
        (
            LayoutSpec::LIST_ROW_COMPACT_SINGLE_HEIGHT,
            LayoutSpec::LIST_ROW_COMPACT_GAP,
        )
    } else if spec.is_slim && spec.is_active && spec.vault_unlocked {
        (
            LayoutSpec::LIST_ROW_SLIM_ACCOUNT_EXPANDED_HEIGHT,
            LayoutSpec::LIST_ROW_VAULT_GAP,
        )
    } else if spec.is_slim {
        (
            LayoutSpec::LIST_ROW_SLIM_ACCOUNT_HEIGHT,
            LayoutSpec::LIST_ROW_VAULT_GAP,
        )
    } else {
        (
            LayoutSpec::LIST_ROW_VAULT_HEIGHT,
            LayoutSpec::LIST_ROW_VAULT_GAP,
        )
    };
    ((base_h * font_factor * s).round(), spx(s, base_gap))
}

/// Renders a single vault credential row according to [`VaultRowRenderSpec`] from password-free metadata.
pub fn render_vault_list_row_v2(
    spec: VaultRowRenderSpec,
    entry: &VaultRowMeta,
    palette: &ThemePalette,
    actions: VaultRowActions,
) -> AnyElement {
    let s = normalize_ui_scale(spec.ui_scale);
    let (scaled_height, scaled_gap) = resolve_vault_row_metrics(spec);

    let inner_row = if spec.list_item_style == ListItemStyle::CompactSingleLine {
        render_compact_single_vault_row(spec, entry, scaled_height, s, palette)
    } else if spec.is_slim && spec.is_active && spec.vault_unlocked {
        render_slim_expanded_vault_row(spec, entry, scaled_height, s, palette, &actions)
    } else if spec.is_slim {
        render_slim_resting_vault_row(spec, entry, scaled_height, s, palette)
    } else {
        render_dual_vault_row(spec, entry, scaled_height, s, palette)
    };

    let ix = spec.ix;
    let on_activate = Rc::clone(&actions.on_activate);
    let on_hover = Rc::clone(&actions.on_hover);
    let on_ctx = Rc::clone(&actions.on_context_menu);
    let _ = &actions.on_quick_delete;

    div()
        .id(SharedString::from(format!("vault-row-{}", entry.id.0)))
        .w_full()
        .h(px(scaled_height + scaled_gap))
        .pb(px(scaled_gap))
        .on_hover(move |hovered, _, cx| {
            if !is_blind_dragging() {
                on_hover(ix, *hovered, cx);
            }
        })
        .on_mouse_down(MouseButton::Left, |_, _, _| {
            reset_blind_drag_click_guard();
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_activate(ix, cx);
            }
        })
        .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
            cx.stop_propagation();
            on_ctx(ix, ev.position, cx);
        })
        .child(inner_row)
        .into_any_element()
}

/// Backward-compatible dual-pane vault row renderer forwarding to [`render_vault_list_row_v2`].
pub fn render_vault_list_row(
    ix: usize,
    entry: &VaultRowMeta,
    is_active: bool,
    is_pointer_hovered: bool,
    ui_scale: f32,
    palette: &ThemePalette,
    actions: VaultRowActions,
) -> AnyElement {
    render_vault_list_row_v2(
        VaultRowRenderSpec {
            ix,
            is_active,
            is_pointer_hovered,
            is_slim: false,
            vault_unlocked: true,
            list_item_style: ListItemStyle::DefaultTwoLine,
            font_scale: UiFontScale::Compact,
            ui_scale,
            primary_modifier_is_command: primary_modifier_is_command(),
        },
        entry,
        palette,
        actions,
    )
}

pub(crate) fn shortcut_keycap_label(ix: usize, primary_is_cmd: bool) -> String {
    if primary_is_cmd {
        format!("⌘{}", ix + 1)
    } else {
        format!("^{}", ix + 1)
    }
}

fn render_compact_single_vault_row(
    spec: VaultRowRenderSpec,
    entry: &VaultRowMeta,
    scaled_height: f32,
    s: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let pill_bg = if spec.is_active {
        palette.bg_subcard
    } else {
        palette.bg_control_secondary
    };

    seamless_list_row_shell(
        SharedString::from(format!("vault-row-compact-{}", entry.id.0)),
        SeamlessRowGeometry::COMPACT_SINGLE_31,
        scaled_height,
        spec.is_active,
        spec.is_pointer_hovered,
        s,
        palette,
    )
    .child(app_icon(
        AppIcon::Key,
        spx(s, 13.0),
        palette.accent_amber_ink,
    ))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .text_size(px(spx(s, spec.font_scale.px(10.8))))
            .line_height(px(spx(s, spec.font_scale.px(14.0))))
            .font_weight(if spec.is_active {
                ui_weight_bold()
            } else {
                FontWeight::MEDIUM
            })
            .text_color(palette.text_primary)
            .truncate()
            .child(entry.title.clone()),
    )
    .child(
        div()
            .flex_shrink_0()
            .rounded(px(spx(s, 4.0)))
            .py(px(spx(s, 1.5)))
            .px(px(spx(s, 5.0)))
            .bg(pill_bg)
            .font_family(inter_font_family())
            .text_size(px(spx(s, 8.5)))
            .line_height(px(spx(s, 10.5)))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_muted)
            .child(crate::t!("footer.vault_encrypted").into_owned()),
    )
    .when(spec.is_active, |el| {
        el.child(keycap_pill("↵", KeycapTone::SolidBlue, 8.5, s, palette))
    })
    .when(!spec.is_active && spec.ix < 9, |el| {
        let label = shortcut_keycap_label(spec.ix, spec.primary_modifier_is_command);
        let tone = if spec.is_pointer_hovered {
            KeycapTone::Default
        } else {
            KeycapTone::Muted
        };
        el.child(keycap_pill(&label, tone, 8.5, s, palette))
    })
    .into_any_element()
}

fn render_slim_expanded_vault_row(
    spec: VaultRowRenderSpec,
    entry: &VaultRowMeta,
    scaled_height: f32,
    s: f32,
    palette: &ThemePalette,
    actions: &VaultRowActions,
) -> AnyElement {
    let (monogram, tone) = resolve_vault_monogram(&entry.title);
    let masked_sub = format!("{} · ••••••••", entry.username);
    let entry_id = entry.id;
    let ix = spec.ix;

    let autofill_cb = actions.on_autofill_inline.clone();
    let fallback_activate = Rc::clone(&actions.on_activate);
    let copy_user_cb: Option<VaultEntryActionCb> = actions.on_copy_username_inline.clone();
    let autofill_for_user = actions.on_autofill_inline.clone();
    let copy_pass_cb: Option<VaultEntryActionCb> = actions.on_copy_password_inline.clone();
    let autofill_for_pass = actions.on_autofill_inline.clone();

    let autofill_btn = div()
        .id(SharedString::from(format!(
            "vault-inline-autofill-{}",
            entry_id.0
        )))
        .cursor_pointer()
        .flex_1()
        .h(px(spx(s, 26.0)))
        .px(px(spx(s, 10.0)))
        .rounded(px(spx(s, 8.0)))
        .bg(palette.accent_blue)
        .hover(|st| st.opacity(0.92))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(s, 10.0)))
        .line_height(px(spx(s, 14.0)))
        .font_weight(ui_weight_bold())
        .text_color(palette.accent_on_primary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                if let Some(cb) = &autofill_cb {
                    cb(entry_id, AutofillAction::FullSequence);
                } else {
                    fallback_activate(ix, cx);
                }
            }
        })
        .child(crate::t!("vault.autofill_short").into_owned());

    let copy_user_btn = render_slim_inline_secondary_btn(
        SharedString::from(format!("vault-inline-copy-user-{}", entry_id.0)),
        crate::t!("vault.copy_username_short").into_owned(),
        s,
        palette,
        move |cx| {
            if let Some(cb) = &copy_user_cb {
                cb(entry_id, cx);
            } else if let Some(af) = &autofill_for_user {
                af(entry_id, AutofillAction::UsernameOnly);
            }
        },
    );

    let copy_pass_btn = render_slim_inline_secondary_btn(
        SharedString::from(format!("vault-inline-copy-pass-{}", entry_id.0)),
        crate::t!("vault.copy_password_short").into_owned(),
        s,
        palette,
        move |cx| {
            if let Some(cb) = &copy_pass_cb {
                cb(entry_id, cx);
            } else if let Some(af) = &autofill_for_pass {
                af(entry_id, AutofillAction::PasswordOnly);
            }
        },
    );

    div()
        .id(SharedString::from(format!(
            "vault-row-expanded-{}",
            entry_id.0
        )))
        .w_full()
        .h(px(scaled_height))
        .rounded(px(spx(s, LayoutSpec::SUBCARD_RADIUS)))
        .bg(palette.bg_selected)
        .py(px(spx(s, 9.0)))
        .px(px(spx(s, 10.0)))
        .cursor_pointer()
        .flex()
        .flex_col()
        .justify_between()
        .gap(px(spx(s, 8.0)))
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 8.0)))
                .child(type_badge_tile(&monogram, tone, 26.0, 7.0, 9.5, s, palette))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(spx(s, 1.0)))
                        .child(
                            div()
                                .text_size(px(spx(s, spec.font_scale.px(11.5))))
                                .line_height(px(spx(s, spec.font_scale.px(15.0))))
                                .font_weight(ui_weight_bold())
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(entry.title.clone()),
                        )
                        .child(
                            div()
                                .font_family(mono_font_family())
                                .text_size(px(spx(s, spec.font_scale.px(9.5))))
                                .line_height(px(spx(s, spec.font_scale.px(13.0))))
                                .text_color(palette.text_muted)
                                .truncate()
                                .child(masked_sub),
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(spx(s, 5.0)))
                .child(autofill_btn)
                .child(copy_user_btn)
                .child(copy_pass_btn),
        )
        .into_any_element()
}

fn render_slim_inline_secondary_btn(
    id: SharedString,
    label: String,
    s: f32,
    palette: &ThemePalette,
    on_press: impl Fn(&mut App) + 'static,
) -> AnyElement {
    let hover_bg = palette.bg_keycap;
    div()
        .id(id)
        .cursor_pointer()
        .flex_shrink_0()
        .h(px(spx(s, 26.0)))
        .px(px(spx(s, 8.0)))
        .rounded(px(spx(s, 8.0)))
        .bg(palette.bg_control_secondary)
        .hover(move |st| st.bg(hover_bg))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(spx(s, 10.0)))
        .line_height(px(spx(s, 14.0)))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_secondary)
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            reset_blind_drag_click_guard();
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, move |_, _, cx| {
            cx.stop_propagation();
            if !is_blind_dragging() && !was_blind_drag_consumed() {
                on_press(cx);
            }
        })
        .child(label)
        .into_any_element()
}

fn render_slim_resting_vault_row(
    spec: VaultRowRenderSpec,
    entry: &VaultRowMeta,
    scaled_height: f32,
    s: f32,
    palette: &ThemePalette,
) -> AnyElement {
    const SLIM_ACCOUNT_GEOMETRY: SeamlessRowGeometry = SeamlessRowGeometry {
        pad_top: 7.0,
        pad_right: 9.0,
        pad_bottom: 7.0,
        pad_left: 10.0,
        item_gap: 8.0,
        ..SeamlessRowGeometry::SLIM_ACCOUNT
    };

    let (monogram, tone) = resolve_vault_monogram(&entry.title);
    let mask_pill_bg = if spec.is_pointer_hovered {
        palette.bg_keycap
    } else {
        palette.bg_keycap_muted
    };

    seamless_list_row_shell(
        SharedString::from(format!("vault-row-slim-{}", entry.id.0)),
        SLIM_ACCOUNT_GEOMETRY,
        scaled_height,
        spec.is_active,
        spec.is_pointer_hovered,
        s,
        palette,
    )
    .child(type_badge_tile(&monogram, tone, 26.0, 7.0, 9.5, s, palette))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(spx(s, 1.0)))
            .child(
                div()
                    .text_size(px(spx(s, spec.font_scale.px(11.5))))
                    .line_height(px(spx(s, spec.font_scale.px(15.0))))
                    .font_weight(if spec.is_active {
                        ui_weight_bold()
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(palette.text_primary)
                    .truncate()
                    .child(entry.title.clone()),
            )
            .child(
                div()
                    .text_size(px(spx(s, spec.font_scale.px(9.5))))
                    .line_height(px(spx(s, spec.font_scale.px(13.0))))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(entry.username.clone()),
            ),
    )
    .child(
        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(spx(s, 4.0)))
            .child(
                div()
                    .rounded(px(spx(s, 5.0)))
                    .py(px(spx(s, 2.0)))
                    .px(px(spx(s, 6.0)))
                    .bg(mask_pill_bg)
                    .text_size(px(spx(s, 9.0)))
                    .line_height(px(spx(s, 13.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.text_muted)
                    .child(crate::t!("vault.masked_badge").into_owned()),
            )
            .when(spec.is_active, |el| {
                el.child(keycap_pill("↵", KeycapTone::Selected, 8.5, s, palette))
            })
            .when(!spec.is_active && spec.ix < 9, |el| {
                let label = shortcut_keycap_label(spec.ix, spec.primary_modifier_is_command);
                let keycap_tone = if spec.is_pointer_hovered {
                    KeycapTone::Default
                } else {
                    KeycapTone::Muted
                };
                el.child(keycap_pill(&label, keycap_tone, 8.5, s, palette))
            }),
    )
    .into_any_element()
}

fn render_dual_vault_row(
    spec: VaultRowRenderSpec,
    entry: &VaultRowMeta,
    scaled_height: f32,
    s: f32,
    palette: &ThemePalette,
) -> AnyElement {
    let (monogram, tone) = resolve_vault_monogram(&entry.title);

    seamless_list_row_shell(
        SharedString::from(format!("vault-row-dual-{}", entry.id.0)),
        SeamlessRowGeometry::DUAL_VAULT,
        scaled_height,
        spec.is_active,
        spec.is_pointer_hovered,
        s,
        palette,
    )
    .child(type_badge_tile(&monogram, tone, 26.0, 7.0, 9.5, s, palette))
    .child(
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(spx(s, 2.0)))
            .child(
                div()
                    .text_size(px(spx(s, spec.font_scale.px(11.5))))
                    .line_height(px(spx(s, spec.font_scale.px(15.0))))
                    .font_weight(if spec.is_active {
                        ui_weight_bold()
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(palette.text_primary)
                    .truncate()
                    .child(entry.title.clone()),
            )
            .child(
                div()
                    .text_size(px(spx(s, spec.font_scale.px(9.5))))
                    .line_height(px(spx(s, spec.font_scale.px(13.0))))
                    .text_color(palette.text_muted)
                    .truncate()
                    .child(entry.username.clone()),
            ),
    )
    .when(spec.is_active, |el| {
        el.child(keycap_pill("↵", KeycapTone::Selected, 8.5, s, palette))
    })
    .when(!spec.is_active && spec.ix < 9, |el| {
        let label = shortcut_keycap_label(spec.ix, spec.primary_modifier_is_command);
        let keycap_tone = if spec.is_pointer_hovered {
            KeycapTone::Default
        } else {
            KeycapTone::Muted
        };
        el.child(keycap_pill(&label, keycap_tone, 8.5, s, palette))
    })
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcut_keycap_label_adapts_to_command_and_control_platforms() {
        assert_eq!(shortcut_keycap_label(0, true), "⌘1");
        assert_eq!(shortcut_keycap_label(4, true), "⌘5");
        assert_eq!(shortcut_keycap_label(0, false), "^1");
        assert_eq!(shortcut_keycap_label(8, false), "^9");
    }

    #[test]
    fn dual_vault_and_compact_row_geometries_match_layout_constants() {
        let base_spec = VaultRowRenderSpec {
            ix: 0,
            is_active: false,
            is_pointer_hovered: false,
            is_slim: false,
            vault_unlocked: true,
            list_item_style: ListItemStyle::DefaultTwoLine,
            font_scale: UiFontScale::Compact,
            ui_scale: 1.0,
            primary_modifier_is_command: true,
        };
        assert_eq!(resolve_vault_row_metrics(base_spec), (45.0, 3.0));

        let slim_resting = VaultRowRenderSpec {
            is_slim: true,
            ..base_spec
        };
        assert_eq!(resolve_vault_row_metrics(slim_resting), (46.0, 3.0));

        let slim_expanded = VaultRowRenderSpec {
            is_slim: true,
            is_active: true,
            vault_unlocked: true,
            ..base_spec
        };
        assert_eq!(resolve_vault_row_metrics(slim_expanded), (81.0, 3.0));

        let slim_locked_selected = VaultRowRenderSpec {
            is_slim: true,
            is_active: true,
            vault_unlocked: false,
            ..base_spec
        };
        assert_eq!(resolve_vault_row_metrics(slim_locked_selected), (46.0, 3.0));

        let compact_single = VaultRowRenderSpec {
            is_slim: true,
            is_active: true,
            list_item_style: ListItemStyle::CompactSingleLine,
            ..base_spec
        };
        assert_eq!(resolve_vault_row_metrics(compact_single), (31.0, 2.5));
    }
}
