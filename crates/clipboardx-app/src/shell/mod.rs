pub mod capsule;
pub mod hover_preview_popup;
pub mod pin_sticker;
pub mod tray_menu;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use clipboardx_model::{
    CapsuleExpandTrigger, ClipItemId, ClipKind, HotkeyEventKind, LayoutSpec, PlatformBridge,
    SettingsTab, SmartSubtype, WindowBlurBehavior, WindowPopupPosition,
};
use clipboardx_platform::hotkey::TriggerOutcome;
use clipboardx_platform::{
    HoverPopupPlacement, TrayAction, WindowResizeEdge, apply_own_window_visual_bounds,
    bring_own_window_to_front, configure_custom_shadow_window, configure_transient_popup_window,
    cursor_monitor_work_area, cursor_screen_pos, cursor_screen_y, is_any_mouse_button_down,
    is_cursor_over_hover_preview, is_cursor_over_own_window, is_hotkey_any_key_held,
    is_hotkey_main_key_held, is_left_mouse_button_down, move_own_window_visual_to,
    own_window_monitor_work_area, own_window_visual_origin, own_window_visual_rect,
    position_hover_preview_popup, predict_clamped_visual_origin, remember_own_window_hwnd,
    reset_hover_preview_popup_hwnd, reset_transient_popup_hwnd, resize_own_window_clamped,
    set_own_window_topmost, snap_capsule_after_drag, trim_process_working_set,
};
#[cfg(target_os = "windows")]
use clipboardx_platform::{
    begin_native_window_resize, hide_hover_preview_popup, is_own_process_foreground,
};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, AnyWindowHandle, App, AppContext, Bounds, Context, CursorStyle, Entity, Image,
    ImageFormat, MouseButton, Render, ResizeEdge, Task, Window, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, div, point, px, size,
};

use crate::history::preview::PreparedPreview;
use crate::history::{
    HistoryPanel, HoverPreviewRequest, HoverPreviewTarget, PanelRequest, load_data_uri_image,
};
use crate::icons::{BlindDragTracker, is_blind_dragging};
use crate::settings::SettingsView;
use crate::shell::capsule::{
    CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_WIDTH, CAPSULE_PULSE_MS, capsule_liquid_glass_style,
    render_idle_mini_capsule,
};
use crate::shell::hover_preview_popup::{
    HOVER_CARD_GAP, HOVER_CARD_RADIUS, HOVER_POPUP_CANVAS_HEIGHT, HOVER_POPUP_CANVAS_WIDTH,
    HoverPreviewPopupView, HoverPreviewSpec, compute_spec_geometry,
};
use crate::shell::pin_sticker::{
    PinStickerPayload, PinStickerView, compute_pin_base_size, next_cascade_offset,
    pin_window_total_size,
};
use crate::shell::tray_menu::{TRAY_MENU_HEIGHT, TRAY_MENU_WIDTH, TrayMenuView};
use crate::state::{AppRuntime, UiEvent};
use crate::theme::{
    MotionSpec, ThemePalette, ThemeSignature, Typography, TypographySignature, ease_out_expo_cubic,
    lerp_f32, spring_overshoot, sync_component_theme,
};

const DOCK_MARGIN_LOGICAL: f32 = 12.0;
const CAPSULE_DOCK_MARGIN_LOGICAL: f32 = 10.0;
const CAPSULE_SNAP_THRESHOLD_LOGICAL: f32 = 42.0;
const CAPSULE_OVERHANG_ALLOWANCE_LOGICAL: f32 = 16.0;
const CAPSULE_IDLE_RADIUS: f32 = CAPSULE_IDLE_WIDTH * 0.5;
const CAPSULE_LEAVE_COLLAPSE_MS: u64 = 650;
const HOVER_OPEN_DEBOUNCE_MS: u64 = 110;
const HOVER_SCRUB_COALESCE_MS: u64 = 20;
const HOVER_BRIDGE_GRACE_MS: u64 = 140;

/// Generous `52px` outer transparent margin around the visual rounded surface on Windows so
/// multi-layer diffused ambient shadows decay completely to `0.0` alpha well before reaching the
/// native HWND edge (preventing any square/rectangular shadow cutoff box), paired with
/// `WM_NCHITTEST -> HTTRANSPARENT` pass-through for all exterior pixels.
#[cfg(target_os = "windows")]
pub const WINDOW_SHADOW_MARGIN: f32 = 52.0;
#[cfg(not(target_os = "windows"))]
pub const WINDOW_SHADOW_MARGIN: f32 = 0.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActivePage {
    History,
    Settings,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FloatingStage {
    FullPanel,
    MiniCapsuleIdle,
}

/// Placement state of the `38x58` floating mini-capsule.
/// Magnetic edge snapping applies exclusively when dragging the mini-capsule; dragging the
/// expanded panel leaves it freely positioned in place without snapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CapsulePlacement {
    /// Magnetically docked against the left or right monitor work-area edge.
    Docked { right: bool, center_y: Option<i32> },
    /// Freely floating inside the monitor work area away from snapped edges.
    Free { vis_x: i32, vis_y: i32 },
}

/// Deferred native HWND action executed atomically when a closing `ShellMorphAnim` reaches `1.0`.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MorphCompletion {
    None,
    /// Shrinks the native HWND to `38x58` at `target_vis_origin` and plays the landing settle bounce.
    ShrinkToCapsuleIdle {
        target_vis_origin: Option<(i32, i32)>,
    },
    /// Switches `HistoryPanel` to slim mode (`if apply_slim`) and shrinks the native HWND to `328px`
    /// at `target_origin` after a zero-reflow `680 -> 328` GPU shell morph.
    ShrinkToSlimPanel {
        target_origin: Option<(i32, i32)>,
        target_height: f32,
        apply_slim: bool,
    },
}

/// Unified zero-reflow pure-GPU morph transition (`x`, `y`, `width`, `height`, `radius`, `opacity`)
/// shared across all window transitions:
/// - Capsule (`38x58`) <-> Full slim (`328x420`) / dual-pane (`680x420`) panel (`220ms`)
/// - Slim <-> Dual-pane drawer toggle (`328x420 <-> 680x420`, `180ms`)
/// - Slim <-> Settings width transition (`328x420 <-> 680x420`, `180ms`)
///
/// Interpolating exact local `(from_x, from_y) -> (to_x, to_y)` offsets guarantees `0.0px` physical
/// screen-coordinate discontinuity whether the capsule or panel is docked at a screen edge, partially
/// clamped near a boundary, or floating freely in the middle of the desktop.
#[derive(Debug, Clone, Copy)]
struct ShellMorphAnim {
    from_x: f32,
    from_y: f32,
    from_w: f32,
    from_h: f32,
    from_r: f32,
    to_x: f32,
    to_y: f32,
    to_w: f32,
    to_h: f32,
    to_r: f32,
    inner_w: f32,
    inner_h: f32,
    fade_content: bool,
    glide_window: Option<((i32, i32), (i32, i32))>,
    completion: MorphCompletion,
    started_at: Instant,
    duration_ms: f32,
}

impl ShellMorphAnim {
    fn raw_progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0 / self.duration_ms)
            .clamp(0.0, 1.0)
    }

    fn is_closing_to_idle(&self) -> bool {
        matches!(self.completion, MorphCompletion::ShrinkToCapsuleIdle { .. })
    }

    fn sample(&self, now: Instant) -> (f32, f32, f32, f32, f32, f32, bool) {
        let raw = self.raw_progress(now);
        let p = ease_out_expo_cubic(raw);
        (
            lerp_f32(self.from_x, self.to_x, p),
            lerp_f32(self.from_y, self.to_y, p),
            lerp_f32(self.from_w, self.to_w, p),
            lerp_f32(self.from_h, self.to_h, p),
            lerp_f32(self.from_r, self.to_r, p),
            p,
            raw >= 1.0,
        )
    }
}

/// Input parameters for resolving main panel invocation coordinates across monitor layouts.
pub(crate) struct PopupPositionInput {
    pub mode: WindowPopupPosition,
    pub phys_w: i32,
    pub phys_h: i32,
    pub margin: i32,
    pub cursor_pos: Option<(i32, i32)>,
    pub cursor_work_area: Option<(i32, i32, i32, i32)>,
    pub remembered_origin: Option<(i32, i32)>,
    pub fallback_work_area: Option<(i32, i32, i32, i32)>,
}

/// Computes target physical visual `(x, y)` origin for invoking the main panel according to
/// the user's `WindowPopupPosition` setting (`AutoEdge` / `FollowCursor` / `RememberLast`),
/// always clamped strictly inside the active monitor work area.
pub(crate) fn compute_popup_visual_origin(input: PopupPositionInput) -> Option<(i32, i32)> {
    let PopupPositionInput {
        mode,
        phys_w,
        phys_h,
        margin,
        cursor_pos,
        cursor_work_area,
        remembered_origin,
        fallback_work_area,
    } = input;
    let work = cursor_work_area.or(fallback_work_area)?;
    let (wl, wt, wr, wb) = work;
    let min_x = wl + margin;
    let max_x = (wr - phys_w - margin).max(min_x);
    let min_y = wt + margin;
    let max_y = (wb - phys_h - margin).max(min_y);

    match mode {
        WindowPopupPosition::AutoEdge => {
            let x = max_x;
            let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
            Some((x, y))
        }
        WindowPopupPosition::FollowCursor => {
            if let Some((cx, cy)) = cursor_pos {
                let offset = (margin.max(8) + 6).min(24);
                let x = (cx + offset).clamp(min_x, max_x);
                let y = (cy + offset).clamp(min_y, max_y);
                Some((x, y))
            } else {
                let x = (wl + (wr - wl - phys_w) / 2).clamp(min_x, max_x);
                let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
                Some((x, y))
            }
        }
        WindowPopupPosition::RememberLast => {
            if let Some((rx, ry)) = remembered_origin {
                // Clamp gently against the fallback/current work area if known, preserving multi-monitor positions
                // when `rx, ry` already sit on another screen.
                if let Some((fwl, fwt, fwr, fwb)) = fallback_work_area
                    && rx >= fwl - phys_w / 2
                    && rx <= fwr
                    && ry >= fwt - phys_h / 2
                    && ry <= fwb
                {
                    let fmin_x = fwl + margin;
                    let fmax_x = (fwr - phys_w - margin).max(fmin_x);
                    let fmin_y = fwt + margin;
                    let fmax_y = (fwb - phys_h - margin).max(fmin_y);
                    Some((rx.clamp(fmin_x, fmax_x), ry.clamp(fmin_y, fmax_y)))
                } else {
                    Some((rx, ry))
                }
            } else {
                let x = (wl + (wr - wl - phys_w) / 2).clamp(min_x, max_x);
                let y = (wt + (wb - wt - phys_h) / 2).clamp(min_y, max_y);
                Some((x, y))
            }
        }
    }
}

/// Computes exact physical panel visual origin `(panel_x, panel_y)` when expanding from the
/// `38x58` mini-capsule `cap_rect = (l, t, r, b)` within `work_area = (wl, wt, wr, wb)`, ensuring
/// free mid-screen capsules stay completely enclosed inside the target panel so the initial morph
/// frame lands at the exact physical capsule pixel coordinates with zero jump.
fn compute_panel_bounds_from_capsule(
    cap_rect: (i32, i32, i32, i32),
    work_area: (i32, i32, i32, i32),
    placement: CapsulePlacement,
    saved_free_offset: Option<(i32, i32)>,
    phys_panel_w: i32,
    phys_panel_h: i32,
    phys_panel_margin: i32,
) -> (i32, i32, Option<(i32, i32)>) {
    let (wl, wt, wr, wb) = work_area;
    let (cap_l, cap_t, cap_r, cap_b) = cap_rect;
    let cap_cx = (cap_l + cap_r) / 2;
    let cap_cy = (cap_t + cap_b) / 2;
    let margin = phys_panel_margin.max(0);
    let min_x = wl + margin;
    let max_x = (wr - phys_panel_w - margin).max(min_x);
    let min_y = wt + margin;
    let max_y = (wb - phys_panel_h - margin).max(min_y);

    match placement {
        CapsulePlacement::Docked { right, center_y } => {
            let px_x = if right { max_x } else { min_x };
            let cy = center_y.unwrap_or(cap_cy);
            let px_y = (cy - phys_panel_h / 2).clamp(min_y, max_y);
            (px_x, px_y, None)
        }
        CapsulePlacement::Free { .. } => {
            let (raw_x, raw_y) = if let Some((ox, oy)) = saved_free_offset {
                (cap_l - ox, cap_t - oy)
            } else {
                (cap_cx - phys_panel_w / 2, cap_cy - phys_panel_h / 2)
            };
            let mut px_x = raw_x.clamp(min_x, max_x);
            let mut px_y = raw_y.clamp(min_y, max_y);

            let contain_min_x = cap_r - phys_panel_w;
            let contain_max_x = cap_l;
            if contain_min_x <= contain_max_x {
                px_x = px_x.clamp(contain_min_x, contain_max_x);
            }
            let contain_min_y = cap_b - phys_panel_h;
            let contain_max_y = cap_t;
            if contain_min_y <= contain_max_y {
                px_y = px_y.clamp(contain_min_y, contain_max_y);
            }

            px_x = px_x.clamp(wl, (wr - phys_panel_w).max(wl));
            px_y = px_y.clamp(wt, (wb - phys_panel_h).max(wt));
            (px_x, px_y, Some((cap_l - px_x, cap_t - px_y)))
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CapsuleCollapsePlan {
    cap_x: i32,
    cap_y: i32,
    to_local_x: f32,
    to_local_y: f32,
    glide_window: Option<((i32, i32), (i32, i32))>,
    updated_placement: CapsulePlacement,
}

/// Computes the exact collapse trajectory from `panel_rect = (pl, pt, pr, pb)` into the `38x58`
/// mini-capsule: collapses purely in-place (`glide_window = None`) whenever the target capsule lies
/// inside the panel bounds, or glides the OS window smoothly (`SWP_NOSIZE`) when folding a distant
/// mid-screen panel into a docked edge capsule so the transition finishes with `0.0px` teleportation.
fn compute_capsule_collapse_plan(
    panel_rect: (i32, i32, i32, i32),
    work_area: (i32, i32, i32, i32),
    placement: CapsulePlacement,
    cap_metrics: (i32, i32, i32, i32),
    scale: f32,
) -> CapsuleCollapsePlan {
    let (phys_cap_w, phys_cap_h, phys_cap_margin, phys_overhang_allowance) = cap_metrics;
    let (wl, wt, wr, wb) = work_area;
    let (pl, pt, pr, pb) = panel_rect;
    let pw = (pr - pl).max(phys_cap_w);
    let ph = (pb - pt).max(phys_cap_h);
    let margin = phys_cap_margin.max(0);

    let (cap_x, cap_y, updated_placement) = match placement {
        CapsulePlacement::Docked { right, center_y } => {
            let min_x = wl + margin;
            let max_x = (wr - phys_cap_w - margin).max(min_x);
            let min_y = wt + margin;
            let max_y = (wb - phys_cap_h - margin).max(min_y);
            let cx = if right { max_x } else { min_x };
            let cy_mid = center_y.unwrap_or(wt + (wb - wt) / 2);
            let cy = (cy_mid - phys_cap_h / 2).clamp(min_y, max_y);
            (
                cx,
                cy,
                CapsulePlacement::Docked {
                    right,
                    center_y: Some(cy + phys_cap_h / 2),
                },
            )
        }
        CapsulePlacement::Free { vis_x, vis_y } => {
            let cx = vis_x.clamp(wl, (wr - phys_cap_w).max(wl));
            let cy = vis_y.clamp(wt, (wb - phys_cap_h).max(wt));
            (
                cx,
                cy,
                CapsulePlacement::Free {
                    vis_x: cx,
                    vis_y: cy,
                },
            )
        }
    };

    let allow = phys_overhang_allowance.max(0);
    let inside_x = cap_x >= pl - allow && cap_x + phys_cap_w <= pr + allow;
    let inside_y = cap_y >= pt - allow && cap_y + phys_cap_h <= pb + allow;
    let inv_scale = 1.0 / scale.max(0.5);

    if inside_x && inside_y {
        let to_local_x = (cap_x - pl) as f32 * inv_scale;
        let to_local_y = (cap_y - pt) as f32 * inv_scale;
        CapsuleCollapsePlan {
            cap_x,
            cap_y,
            to_local_x,
            to_local_y,
            glide_window: None,
            updated_placement,
        }
    } else {
        let local_px_x = (cap_x - pl).clamp(0, (pw - phys_cap_w).max(0));
        let local_px_y = (cap_y - pt).clamp(0, (ph - phys_cap_h).max(0));
        let end_win_x = cap_x - local_px_x;
        let end_win_y = cap_y - local_px_y;
        let to_local_x = local_px_x as f32 * inv_scale;
        let to_local_y = local_px_y as f32 * inv_scale;
        CapsuleCollapsePlan {
            cap_x,
            cap_y,
            to_local_x,
            to_local_y,
            glide_window: Some(((pl, pt), (end_win_x, end_win_y))),
            updated_placement,
        }
    }
}

/// Computes the exact target origin `(target_x, target_y)` and local morph offset `(to_x, to_y)`
/// when collapsing a `680px` dual-pane / settings panel down to a `328px` slim panel.
fn compute_slim_collapse_target(
    cur_origin: (i32, i32),
    settled_expand_origin: Option<(i32, i32)>,
    pre_expand_origin: Option<(i32, i32)>,
    work_area: Option<(i32, i32, i32, i32)>,
    panel_metrics: (i32, i32, i32, i32),
    scale: f32,
) -> (i32, i32, f32, f32) {
    let (phys_dual_w, phys_slim_w, phys_h, phys_margin) = panel_metrics;
    let (cur_x, cur_y) = cur_origin;
    let unmoved = settled_expand_origin
        .is_some_and(|(sx, sy)| (cur_x - sx).abs() <= 4 && (cur_y - sy).abs() <= 4);
    let (mut tx, mut ty) = match pre_expand_origin {
        Some((px_x, px_y)) if unmoved => (px_x, px_y),
        _ => {
            let near_right = work_area
                .is_some_and(|(_, _, wr, _)| wr - (cur_x + phys_dual_w) <= phys_margin + 8);
            if near_right {
                (cur_x + (phys_dual_w - phys_slim_w).max(0), cur_y)
            } else {
                (cur_x, cur_y)
            }
        }
    };

    if let Some((wl, wt, wr, wb)) = work_area {
        let margin = phys_margin.max(0);
        let min_x = wl + margin;
        let max_x = (wr - phys_slim_w - margin).max(min_x);
        let min_y = wt + margin;
        let max_y = (wb - phys_h - margin).max(min_y);
        tx = tx.clamp(min_x, max_x);
        ty = ty.clamp(min_y, max_y);
    }

    let max_span_x = (phys_dual_w - phys_slim_w).max(0);
    tx = tx.clamp(cur_x, cur_x + max_span_x);
    ty = ty.clamp(cur_y - 16, cur_y + 16);

    let inv_scale = 1.0 / scale.max(0.5);
    let to_local_x = (tx - cur_x) as f32 * inv_scale;
    let to_local_y = (ty - cur_y) as f32 * inv_scale;
    (tx, ty, to_local_x, to_local_y)
}

/// Bidirectional main-panel <-> settings page transition (`220ms`).
#[derive(Debug, Clone, Copy)]
struct PageTransition {
    to_settings: bool,
    started_at: Instant,
    duration_ms: f32,
}

impl PageTransition {
    fn raw_progress(&self, now: Instant) -> f32 {
        (now.saturating_duration_since(self.started_at).as_secs_f32() * 1000.0 / self.duration_ms)
            .clamp(0.0, 1.0)
    }

    fn eased_progress(&self, now: Instant) -> f32 {
        ease_out_expo_cubic(self.raw_progress(now))
    }
}

/// Global 280ms theme color cross-fade.
#[derive(Debug, Clone)]
struct ThemeTransition {
    from: ThemePalette,
    to: ThemePalette,
    started_at: Instant,
    duration_ms: f32,
}

enum ShellAction {
    Panel(PanelRequest),
    CapsuleExpandFull,
}

fn sync_native_shadow_region(window: &Window, visual_radius: f32) {
    let scale = window.scale_factor();
    configure_custom_shadow_window(
        (WINDOW_SHADOW_MARGIN * scale).round() as i32,
        (visual_radius * scale).round() as i32,
    );
}

fn sync_native_shadow_region_scaled(scale: f32, visual_radius: f32) {
    configure_custom_shadow_window(
        (WINDOW_SHADOW_MARGIN * scale).round() as i32,
        (visual_radius * scale).round() as i32,
    );
}

fn resize_visual_window(window: &mut Window, visual_w: f32, visual_h: f32) {
    let pad = WINDOW_SHADOW_MARGIN * 2.0;
    window.resize(size(px(visual_w + pad), px(visual_h + pad)));
}

/// Unified single floating window workspace hosting the 3 clean window forms:
/// 1. Pure-icon floating mini-capsule (`38x58`)
/// 2. Full slim single-column panel (`328x420`)
/// 3. Full dual-pane panel & Settings center (`680x420`)
///
/// All stage transitions share the unified zero-reflow VSync GPU morph architecture.
pub struct AppWorkspaceView {
    runtime: Rc<AppRuntime>,
    on_action: Rc<dyn Fn(ShellAction)>,
    page: ActivePage,
    stage: FloatingStage,
    capsule_expand_trigger: CapsuleExpandTrigger,
    window_pinned: bool,
    hover_expanded_panel: bool,
    capsule_placement: CapsulePlacement,
    free_capsule_panel_offset: Option<(i32, i32)>,
    history_snapshot_dirty: bool,
    was_slim_before_settings: bool,
    pre_settings_origin: Option<(i32, i32)>,
    settings_settled_origin: Option<(i32, i32)>,
    pre_expand_origin: Option<(i32, i32)>,
    expanded_settled_origin: Option<(i32, i32)>,
    is_focused: bool,
    is_pointer_over: bool,
    hover_entered_at: Option<Instant>,
    hover_left_at: Option<Instant>,
    suppress_hover_until_leave: bool,
    history: Entity<HistoryPanel>,
    settings: Option<Entity<SettingsView>>,
    drag: BlindDragTracker,

    window_geom_task: Option<Task<()>>,
    pending_stage_transition: bool,
    locked_shell_rect: Option<(f32, f32, f32, f32)>,
    frame_scheduled: bool,

    shell_morph: Option<ShellMorphAnim>,
    capsule_hover_pop_start: Option<Instant>,
    capsule_settle_bounce_start: Option<Instant>,
    capsule_pulse_start: Option<Instant>,

    active_theme_sig: ThemeSignature,
    active_typo_sig: TypographySignature,
    active_ui_scale_percent: u16,
    rendered_palette: ThemePalette,
    theme_transition: Option<ThemeTransition>,

    page_transition: Option<PageTransition>,
}

impl AppWorkspaceView {
    fn new(
        runtime: Rc<AppRuntime>,
        on_action: Rc<dyn Fn(ShellAction)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let active_theme_sig = ThemeSignature::from_config(&cfg, window.appearance());
        let active_typo_sig = TypographySignature::from_config(&cfg);
        let rendered_palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&rendered_palette, &cfg, Some(window), cx);

        let history_rt = Rc::clone(&runtime);
        let action_for_panel = Rc::clone(&on_action);
        let history = cx.new(|cx| {
            HistoryPanel::new(
                history_rt,
                Rc::new(move |req| action_for_panel(ShellAction::Panel(req))),
                window,
                cx,
            )
        });

        Self {
            runtime,
            on_action,
            page: ActivePage::History,
            stage: FloatingStage::FullPanel,
            capsule_expand_trigger: cfg.capsule_expand_trigger,
            window_pinned: false,
            hover_expanded_panel: false,
            capsule_placement: CapsulePlacement::Docked {
                right: true,
                center_y: None,
            },
            free_capsule_panel_offset: None,
            history_snapshot_dirty: false,
            was_slim_before_settings: false,
            pre_settings_origin: None,
            settings_settled_origin: None,
            pre_expand_origin: None,
            expanded_settled_origin: None,
            is_focused: true,
            is_pointer_over: false,
            hover_entered_at: None,
            hover_left_at: None,
            suppress_hover_until_leave: false,
            history,
            settings: None,
            drag: BlindDragTracker::default(),
            window_geom_task: None,
            pending_stage_transition: false,
            locked_shell_rect: None,
            frame_scheduled: false,
            shell_morph: None,
            capsule_hover_pop_start: None,
            capsule_settle_bounce_start: None,
            capsule_pulse_start: None,
            active_theme_sig,
            active_typo_sig,
            active_ui_scale_percent: cfg.normalized_ui_scale_percent(),
            rendered_palette,
            theme_transition: None,
            page_transition: None,
        }
    }

    pub fn is_on_settings(&self) -> bool {
        self.page == ActivePage::Settings
    }

    fn dual_width(&self) -> f32 {
        self.runtime.snapshot_config().scaled_dual_width()
    }

    fn slim_width(&self) -> f32 {
        self.runtime.snapshot_config().scaled_slim_width()
    }

    fn base_height(&self) -> f32 {
        self.runtime.snapshot_config().scaled_window_height()
    }

    pub fn is_window_pinned(&self) -> bool {
        self.window_pinned
    }

    pub fn is_editing_inline_form(&self, cx: &App) -> bool {
        !self.is_on_settings() && self.history.read(cx).is_editing_inline_form()
    }

    pub fn is_morphing_or_locked(&self) -> bool {
        self.shell_morph.is_some()
            || self.locked_shell_rect.is_some()
            || self.pending_stage_transition
    }

    pub fn toggle_window_pin(&mut self, cx: &mut Context<'_, Self>) -> bool {
        self.window_pinned = !self.window_pinned;
        let pinned = self.window_pinned;
        if pinned {
            self.hover_expanded_panel = false;
        } else if !self.is_pointer_over {
            self.hover_left_at = Some(Instant::now());
        }
        self.history
            .update(cx, |h, cx| h.set_window_pinned(pinned, cx));
        cx.notify();
        pinned
    }

    pub fn finish_blind_drag(&mut self, window: &Window) -> bool {
        let was_dragging = self.drag.on_mouse_up();
        if was_dragging {
            self.hover_entered_at = None;
            self.hover_left_at = None;
            let scale = window.scale_factor();
            if self.stage == FloatingStage::MiniCapsuleIdle {
                let phys_margin = (CAPSULE_DOCK_MARGIN_LOGICAL * scale).round() as i32;
                let auto_snap = self.runtime.snapshot_config().auto_edge_snap;
                let snap_phys = if auto_snap {
                    (CAPSULE_SNAP_THRESHOLD_LOGICAL * scale).round() as i32
                } else {
                    0
                };
                let cap_h_phys = (CAPSULE_IDLE_HEIGHT * scale).round() as i32;
                if let Some((sx, sy, docked_opt)) = snap_capsule_after_drag(phys_margin, snap_phys)
                {
                    self.free_capsule_panel_offset = None;
                    self.capsule_placement = match docked_opt {
                        Some(right) => CapsulePlacement::Docked {
                            right,
                            center_y: Some(sy + cap_h_phys / 2),
                        },
                        None => CapsulePlacement::Free {
                            vis_x: sx,
                            vis_y: sy,
                        },
                    };
                }
            } else if let Some((pl, pt, pr, pb)) = own_window_visual_rect() {
                // Persist last manually dragged panel position for `WindowPopupPosition::RememberLast`.
                self.runtime.update_config(|c| {
                    c.remembered_window_origin = Some((pl, pt));
                });
                // FullPanel drag release: keep the panel freely in place without magnetic edge
                // snapping, while updating the capsule placement so subsequent collapse stays natural.
                let pw = (pr - pl).max(1);
                let ph = (pb - pt).max(1);
                let cap_w = (CAPSULE_IDLE_WIDTH * scale).round() as i32;
                let cap_h = (CAPSULE_IDLE_HEIGHT * scale).round() as i32;
                match self.capsule_placement {
                    CapsulePlacement::Docked {
                        right: prev_right, ..
                    } => {
                        let right = own_window_monitor_work_area()
                            .map_or(prev_right, |(wl, _, wr, _)| (pl + pr) / 2 >= (wl + wr) / 2);
                        self.capsule_placement = CapsulePlacement::Docked {
                            right,
                            center_y: Some((pt + pb) / 2),
                        };
                    }
                    CapsulePlacement::Free { .. } => {
                        let (ox, oy) = self
                            .free_capsule_panel_offset
                            .unwrap_or(((pw - cap_w) / 2, (ph - cap_h) / 2));
                        let clamped_ox = ox.clamp(0, (pw - cap_w).max(0));
                        let clamped_oy = oy.clamp(0, (ph - cap_h).max(0));
                        self.free_capsule_panel_offset = Some((clamped_ox, clamped_oy));
                        self.capsule_placement = CapsulePlacement::Free {
                            vis_x: pl + clamped_ox,
                            vis_y: pt + clamped_oy,
                        };
                    }
                }
            }
        }
        was_dragging
    }

    fn has_active_animations(&self) -> bool {
        self.shell_morph.is_some()
            || self.theme_transition.is_some()
            || self.page_transition.is_some()
            || self.capsule_hover_pop_start.is_some()
            || self.capsule_settle_bounce_start.is_some()
            || self.capsule_pulse_start.is_some()
    }

    /// Schedules a VSync-aligned `window.on_next_frame` callback to step active animations.
    /// Safe to invoke from any lifecycle phase (event handlers, async tasks, next-frame
    /// callbacks, or `Render::render`): `on_next_frame` schedules and wakes the platform frame
    /// source directly without touching `current_view()`.
    fn schedule_animation_frame(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.frame_scheduled || !self.has_active_animations() {
            return;
        }
        self.frame_scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |ws, cx| {
                ws.frame_scheduled = false;
                ws.step_animations(window, cx);
            });
        });
    }

    /// Advances all active VSync shell animations, propagates interpolated theme state
    /// safely outside `render`, and executes completion transitions atomically.
    fn step_animations(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let now = Instant::now();

        // 1. 280ms global theme palette cross-fade.
        if let Some(tr) = &self.theme_transition {
            let raw_t = (now.saturating_duration_since(tr.started_at).as_secs_f32() * 1000.0
                / tr.duration_ms)
                .clamp(0.0, 1.0);
            let eased = ease_out_expo_cubic(raw_t);
            let current = ThemePalette::lerp(&tr.from, &tr.to, eased);
            self.rendered_palette = current.clone();
            self.history
                .update(cx, |h, cx| h.set_animated_palette(current.clone(), cx));
            if let Some(settings) = &self.settings {
                settings.update(cx, |s, cx| s.set_animated_palette(current, cx));
            }
            if raw_t >= 1.0 {
                self.theme_transition = None;
            }
        }

        // 2. Unified zero-reflow GPU shell morph.
        if let Some(morph) = self.shell_morph {
            let (_, _, _, _, _, p, done) = morph.sample(now);
            if !done {
                if let Some(((sx, sy), (ex, ey))) = morph.glide_window {
                    let gx = (sx as f32 + (ex - sx) as f32 * p).round() as i32;
                    let gy = (sy as f32 + (ey - sy) as f32 * p).round() as i32;
                    let _ = move_own_window_visual_to(gx, gy);
                }
            } else {
                self.shell_morph = None;
                match morph.completion {
                    MorphCompletion::None => {}
                    MorphCompletion::ShrinkToCapsuleIdle { target_vis_origin } => {
                        // Lock shell at the exact final local coordinates until the microtask
                        // pre-commits `MiniCapsuleIdle` immediately prior to `SetWindowPos`,
                        // preventing synchronous `WM_SIZE` from ever rendering an offset frame.
                        self.hover_expanded_panel = false;
                        self.is_focused = false;
                        self.locked_shell_rect =
                            Some((morph.to_x, morph.to_y, morph.to_w, morph.to_h));
                        self.capsule_hover_pop_start = None;
                        let scale = window.scale_factor();
                        let win_handle = window.window_handle();
                        let phys_w = (CAPSULE_IDLE_WIDTH * scale).round() as i32;
                        let phys_h = (CAPSULE_IDLE_HEIGHT * scale).round() as i32;
                        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                            let _ = win_handle.update(cx, |_, _, cx| {
                                let _ = this.update(cx, |ws, _| {
                                    if ws.page == ActivePage::Settings {
                                        ws.page = ActivePage::History;
                                    }
                                    ws.stage = FloatingStage::MiniCapsuleIdle;
                                    ws.locked_shell_rect = None;
                                    ws.capsule_settle_bounce_start = Some(Instant::now());
                                });
                            });
                            sync_native_shadow_region_scaled(scale, CAPSULE_IDLE_RADIUS);
                            let placed = target_vis_origin.is_some_and(|(tx, ty)| {
                                apply_own_window_visual_bounds(tx, ty, phys_w, phys_h, Some(true))
                            });
                            if !placed {
                                let _ = win_handle.update(cx, |_, window, _| {
                                    resize_visual_window(
                                        window,
                                        CAPSULE_IDLE_WIDTH,
                                        CAPSULE_IDLE_HEIGHT,
                                    );
                                });
                            }
                            let cursor_still_on_capsule =
                                is_cursor_over_own_window().unwrap_or(false);
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    ws.is_pointer_over = cursor_still_on_capsule;
                                    ws.suppress_hover_until_leave = cursor_still_on_capsule;
                                    if !cursor_still_on_capsule {
                                        ws.hover_entered_at = None;
                                    }
                                    ws.schedule_animation_frame(window, cx);
                                    cx.notify();
                                });
                                window.refresh();
                            });
                        }));
                    }
                    MorphCompletion::ShrinkToSlimPanel {
                        target_origin,
                        target_height,
                        apply_slim,
                    } => {
                        let slim_w = self.slim_width();
                        self.locked_shell_rect =
                            Some((morph.to_x, morph.to_y, slim_w, target_height));
                        let scale = window.scale_factor();
                        let win_handle = window.window_handle();
                        let phys_w = (slim_w * scale).round() as i32;
                        let phys_h = (target_height * scale).round() as i32;
                        let edge_margin_phys = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
                        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    if apply_slim {
                                        ws.history.update(cx, |h, cx| {
                                            h.apply_slim_mode(true, window, cx);
                                        });
                                    }
                                    ws.locked_shell_rect = None;
                                });
                            });
                            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                            let placed = if let Some((tx, ty)) = target_origin {
                                apply_own_window_visual_bounds(tx, ty, phys_w, phys_h, None)
                            } else {
                                resize_own_window_clamped(phys_w, phys_h, None, edge_margin_phys)
                                    .is_some()
                            };
                            if !placed {
                                let _ = win_handle.update(cx, |_, window, _| {
                                    resize_visual_window(window, slim_w, target_height);
                                });
                            }
                            let _ = win_handle.update(cx, |_, window, cx| {
                                let _ = this.update(cx, |ws, cx| {
                                    ws.schedule_animation_frame(window, cx);
                                    cx.notify();
                                });
                                window.refresh();
                            });
                        }));
                    }
                }
            }
        }

        // 3. Capsule micro animations (hover spring, landing bounce, capture pulse).
        if let Some(s) = self.capsule_hover_pop_start
            && now.saturating_duration_since(s).as_secs_f32() * 1000.0
                >= MotionSpec::CAPSULE_HOVER_SPRING_MS
        {
            self.capsule_hover_pop_start = None;
        }
        if let Some(s) = self.capsule_settle_bounce_start
            && now.saturating_duration_since(s).as_secs_f32() * 1000.0
                >= MotionSpec::CAPSULE_SETTLE_TOTAL_MS
        {
            self.capsule_settle_bounce_start = None;
        }
        if let Some(s) = self.capsule_pulse_start
            && now.saturating_duration_since(s).as_secs_f32() * 1000.0 >= CAPSULE_PULSE_MS
        {
            self.capsule_pulse_start = None;
        }

        // 4. 220ms main-panel <-> settings transition.
        if let Some(tr) = self.page_transition
            && tr.raw_progress(now) >= 1.0
        {
            self.page_transition = None;
            if !tr.to_settings && self.page == ActivePage::History {
                self.settings = None;
            }
        }

        if self.has_active_animations() {
            self.schedule_animation_frame(window, cx);
        }
        cx.notify();
    }

    fn schedule_clamped_resize(
        &mut self,
        visual_w: f32,
        visual_h: f32,
        preferred_origin: Option<(i32, i32)>,
        record_settings_origin: bool,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        let scale = window.scale_factor();
        let win_handle = window.window_handle();
        let phys_w = (visual_w * scale).round() as i32;
        let phys_h = (visual_h * scale).round() as i32;
        let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
            let settled = resize_own_window_clamped(phys_w, phys_h, preferred_origin, phys_margin);
            if settled.is_none() {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, visual_w, visual_h);
                });
            }
            if record_settings_origin {
                let _ = this.update(cx, |ws, _| {
                    ws.settings_settled_origin = settled;
                });
            }
        }));
    }

    /// Performs a zero-reflow pure-GPU `ShellMorphAnim` drawer toggle between `328px` slim and
    /// `680px` dual-pane modes (`180ms`), interpolating exact local `(from_x, from_y)` coordinates
    /// so partial boundary clamping never produces a 1-frame jump.
    pub fn toggle_compact_animated(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page != ActivePage::History || self.stage != FloatingStage::FullPanel {
            return;
        }
        let target_slim = !self.history.read(cx).is_slim();
        let cfg = self.runtime.snapshot_config();
        let cur_h = self.current_visual_height(window);
        let scale = window.scale_factor().max(0.5);
        let win_handle = window.window_handle();
        let edge_margin_phys = (DOCK_MARGIN_LOGICAL * scale).round() as i32;

        self.shell_morph = None;
        self.locked_shell_rect = None;

        let dual_w = self.dual_width();
        let slim_w = self.slim_width();

        if !target_slim {
            // Slim -> Dual: pre-calculate clamped physical target origin `(sx, sy)` and
            // pre-commit `shell_morph` at `from_x = (pre_x - sx) / scale` before `SetWindowPos` so
            // the synchronous `WM_SIZE` repaint lands at `0.0px` physical error.
            let pre_origin = own_window_visual_origin();
            self.pre_expand_origin = pre_origin;
            self.expanded_settled_origin = None;
            let phys_w = (dual_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let animate = cfg.smooth_collapse_animation;
            let predicted =
                predict_clamped_visual_origin(phys_w, phys_h, pre_origin, edge_margin_phys);
            let (from_x, from_y) = match (pre_origin, predicted) {
                (Some((px_x, px_y)), Some((sx, sy))) => {
                    ((px_x - sx) as f32 / scale, (px_y - sy) as f32 / scale)
                }
                _ => (0.0, 0.0),
            };

            self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                let _ = win_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        ws.locked_shell_rect = None;
                        ws.expanded_settled_origin = predicted;
                        ws.history.update(cx, |h, cx| {
                            h.apply_slim_mode(false, window, cx);
                        });
                        if animate {
                            ws.shell_morph = Some(ShellMorphAnim {
                                from_x,
                                from_y,
                                from_w: slim_w,
                                from_h: cur_h,
                                from_r: LayoutSpec::WINDOW_RADIUS,
                                to_x: 0.0,
                                to_y: 0.0,
                                to_w: dual_w,
                                to_h: cur_h,
                                to_r: LayoutSpec::WINDOW_RADIUS,
                                inner_w: dual_w,
                                inner_h: cur_h,
                                fade_content: false,
                                glide_window: None,
                                completion: MorphCompletion::None,
                                started_at: Instant::now(),
                                duration_ms: MotionSpec::DRAWER_EXPAND_MS,
                            });
                        }
                    });
                });

                sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                let placed = if let Some((sx, sy)) = predicted {
                    apply_own_window_visual_bounds(sx, sy, phys_w, phys_h, None)
                } else {
                    resize_own_window_clamped(phys_w, phys_h, pre_origin, edge_margin_phys)
                        .is_some()
                };
                if !placed {
                    let _ = win_handle.update(cx, |_, window, _| {
                        resize_visual_window(window, dual_w, cur_h);
                    });
                }

                let _ = win_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        ws.schedule_animation_frame(window, cx);
                        cx.notify();
                    });
                    window.refresh();
                });
            }));
        } else {
            let phys_dual_w = (dual_w * scale).round() as i32;
            let phys_slim_w = (slim_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let work_area = own_window_monitor_work_area();
            let (target_origin, to_x, to_y) = if let Some(cur_origin) = own_window_visual_origin() {
                let (tx, ty, lx, ly) = compute_slim_collapse_target(
                    cur_origin,
                    self.expanded_settled_origin,
                    self.pre_expand_origin,
                    work_area,
                    (phys_dual_w, phys_slim_w, phys_h, edge_margin_phys),
                    scale,
                );
                (Some((tx, ty)), lx, ly)
            } else {
                (None, 0.0, 0.0)
            };
            self.pre_expand_origin = None;
            self.expanded_settled_origin = None;

            if !cfg.smooth_collapse_animation {
                self.history.update(cx, |h, cx| {
                    h.apply_slim_mode(true, window, cx);
                });
                self.schedule_clamped_resize(slim_w, cur_h, target_origin, false, window, cx);
                return;
            }

            self.shell_morph = Some(ShellMorphAnim {
                from_x: 0.0,
                from_y: 0.0,
                from_w: dual_w,
                from_h: cur_h,
                from_r: LayoutSpec::WINDOW_RADIUS,
                to_x,
                to_y,
                to_w: slim_w,
                to_h: cur_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: dual_w,
                inner_h: cur_h,
                fade_content: false,
                glide_window: None,
                completion: MorphCompletion::ShrinkToSlimPanel {
                    target_origin,
                    target_height: cur_h,
                    apply_slim: true,
                },
                started_at: Instant::now(),
                duration_ms: MotionSpec::DRAWER_COLLAPSE_MS,
            });
            self.schedule_animation_frame(window, cx);
            cx.notify();
        }
    }

    fn start_page_transition(&mut self, to_settings: bool, cx: &mut Context<'_, Self>) {
        let duration_ms = if to_settings {
            MotionSpec::SETTINGS_ENTER_MS
        } else {
            MotionSpec::SETTINGS_EXIT_MS
        };
        self.page_transition = Some(PageTransition {
            to_settings,
            started_at: Instant::now(),
            duration_ms,
        });
        cx.notify();
    }

    /// Triggers a `280ms` VSync-driven global `ThemePalette::lerp` cross-fade.
    fn sync_theme_transition(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let cfg = self.runtime.snapshot_config();
        let next_sig = ThemeSignature::from_config(&cfg, window.appearance());
        if next_sig == self.active_theme_sig {
            return;
        }
        self.active_theme_sig = next_sig;
        let from = self.rendered_palette.clone();
        let to = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&to, &cfg, Some(window), cx);

        self.theme_transition = Some(ThemeTransition {
            from,
            to,
            started_at: Instant::now(),
            duration_ms: MotionSpec::THEME_CROSSFADE_MS,
        });
        self.schedule_animation_frame(window, cx);
        cx.notify();
    }

    fn current_visual_height(&self, window: &Window) -> f32 {
        let raw_h = f32::from(window.viewport_size().height) - WINDOW_SHADOW_MARGIN * 2.0;
        raw_h.max(self.base_height())
    }

    fn ensure_settings_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<SettingsView> {
        if let Some(existing) = &self.settings {
            return existing.clone();
        }
        let weak_close = cx.weak_entity();
        let settings_rt = Rc::clone(&self.runtime);
        let created = cx.new(|cx| {
            SettingsView::new(
                settings_rt,
                Rc::new(move |win, app| {
                    let _ = weak_close.update(app, |ws, cx| ws.exit_settings(win, cx));
                }),
                window,
                cx,
            )
        });
        self.settings = Some(created.clone());
        created
    }

    fn prepare_settings_for_capsule_expand(
        &mut self,
        target_tab: Option<SettingsTab>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.was_slim_before_settings = self.history.read(cx).is_slim();
        self.pre_settings_origin = None;
        self.settings_settled_origin = None;
        let rendered_palette = self.rendered_palette.clone();
        let settings_view = self.ensure_settings_view(window, cx);
        settings_view.update(cx, |s, cx| {
            if let Some(tab) = target_tab {
                s.select_tab(tab, cx);
            } else {
                s.refresh_active_tab_metrics();
            }
            s.set_animated_palette(rendered_palette, cx);
        });
        self.page = ActivePage::Settings;
    }

    pub fn open_settings(
        &mut self,
        target_tab: Option<SettingsTab>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.page == ActivePage::Settings {
            if let Some(tab) = target_tab
                && let Some(settings_view) = &self.settings
            {
                settings_view.update(cx, |s, cx| s.select_tab(tab, cx));
            }
            return;
        }
        let slim_now = self.history.read(cx).is_slim();
        self.was_slim_before_settings = slim_now;
        self.is_focused = true;
        self.stage = FloatingStage::FullPanel;
        self.pending_stage_transition = false;
        self.locked_shell_rect = None;
        self.shell_morph = None;

        let cur_h = self.current_visual_height(window);
        let cur_visual_w = f32::from(window.viewport_size().width) - WINDOW_SHADOW_MARGIN * 2.0;
        let rendered_palette = self.rendered_palette.clone();
        let settings_view = self.ensure_settings_view(window, cx);
        settings_view.update(cx, |s, cx| {
            if let Some(tab) = target_tab {
                s.select_tab(tab, cx);
            } else {
                s.refresh_active_tab_metrics();
            }
            s.set_animated_palette(rendered_palette, cx);
            s.focus_self(window, cx);
        });

        let dual_w = self.dual_width();
        let slim_w = self.slim_width();
        if slim_now || cur_visual_w < dual_w {
            let origin = own_window_visual_origin();
            self.pre_settings_origin = origin;
            self.settings_settled_origin = None;
            let scale = window.scale_factor().max(0.5);
            let win_handle = window.window_handle();
            let phys_w = (dual_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
            let predicted = predict_clamped_visual_origin(phys_w, phys_h, origin, phys_margin);
            let (from_x, from_y) = match (origin, predicted) {
                (Some((px_x, px_y)), Some((sx, sy))) => {
                    ((px_x - sx) as f32 / scale, (px_y - sy) as f32 / scale)
                }
                _ => (0.0, 0.0),
            };

            self.window_geom_task = Some(cx.spawn(async move |this, cx| {
                let _ = win_handle.update(cx, |_, _, cx| {
                    let _ = this.update(cx, |ws, _| {
                        ws.locked_shell_rect = None;
                        ws.page = ActivePage::Settings;
                        ws.settings_settled_origin = predicted;
                        ws.shell_morph = Some(ShellMorphAnim {
                            from_x,
                            from_y,
                            from_w: slim_w,
                            from_h: cur_h,
                            from_r: LayoutSpec::WINDOW_RADIUS,
                            to_x: 0.0,
                            to_y: 0.0,
                            to_w: dual_w,
                            to_h: cur_h,
                            to_r: LayoutSpec::WINDOW_RADIUS,
                            inner_w: dual_w,
                            inner_h: cur_h,
                            fade_content: true,
                            glide_window: None,
                            completion: MorphCompletion::None,
                            started_at: Instant::now(),
                            duration_ms: MotionSpec::DRAWER_EXPAND_MS,
                        });
                    });
                });

                sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
                let placed = if let Some((sx, sy)) = predicted {
                    apply_own_window_visual_bounds(sx, sy, phys_w, phys_h, None)
                } else {
                    resize_own_window_clamped(phys_w, phys_h, origin, phys_margin).is_some()
                };
                if !placed {
                    let _ = win_handle.update(cx, |_, window, _| {
                        resize_visual_window(window, dual_w, cur_h);
                    });
                }

                let _ = win_handle.update(cx, |_, window, cx| {
                    let _ = this.update(cx, |ws, cx| {
                        ws.schedule_animation_frame(window, cx);
                        cx.notify();
                    });
                    window.refresh();
                });
            }));
        } else {
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            self.page = ActivePage::Settings;
            self.start_page_transition(true, cx);
            cx.notify();
        }
    }

    pub fn exit_settings(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.page == ActivePage::History {
            return;
        }
        self.page = ActivePage::History;
        self.is_focused = true;
        self.stage = FloatingStage::FullPanel;

        let cur_h = self.current_visual_height(window);
        let slim_restore = self.history.read(cx).is_slim();
        let need_refresh = self.history_snapshot_dirty;
        self.history_snapshot_dirty = false;
        let palette = self.rendered_palette.clone();
        self.history.update(cx, |h, cx| {
            h.set_animated_palette(palette, cx);
            if need_refresh {
                h.refresh_items(cx);
            }
            h.focus_search(window, cx);
        });

        if self.was_slim_before_settings || slim_restore {
            let dual_w = self.dual_width();
            let slim_w = self.slim_width();
            let scale = window.scale_factor().max(0.5);
            let phys_dual_w = (dual_w * scale).round() as i32;
            let phys_slim_w = (slim_w * scale).round() as i32;
            let phys_h = (cur_h * scale).round() as i32;
            let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
            let work_area = own_window_monitor_work_area();
            let (target_origin, to_x, to_y) = if let Some(cur_origin) = own_window_visual_origin() {
                let (tx, ty, lx, ly) = compute_slim_collapse_target(
                    cur_origin,
                    self.settings_settled_origin,
                    self.pre_settings_origin,
                    work_area,
                    (phys_dual_w, phys_slim_w, phys_h, phys_margin),
                    scale,
                );
                (Some((tx, ty)), lx, ly)
            } else {
                (None, 0.0, 0.0)
            };
            self.was_slim_before_settings = false;
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;

            self.shell_morph = Some(ShellMorphAnim {
                from_x: 0.0,
                from_y: 0.0,
                from_w: dual_w,
                from_h: cur_h,
                from_r: LayoutSpec::WINDOW_RADIUS,
                to_x,
                to_y,
                to_w: slim_w,
                to_h: cur_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: slim_w,
                inner_h: cur_h,
                fade_content: false,
                glide_window: None,
                completion: MorphCompletion::ShrinkToSlimPanel {
                    target_origin,
                    target_height: cur_h,
                    apply_slim: false,
                },
                started_at: Instant::now(),
                duration_ms: MotionSpec::DRAWER_COLLAPSE_MS,
            });
            self.schedule_animation_frame(window, cx);
            cx.notify();
        } else {
            self.was_slim_before_settings = false;
            self.pre_settings_origin = None;
            self.settings_settled_origin = None;
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            self.start_page_transition(false, cx);
            cx.notify();
        }
    }

    /// Smoothly morphs the active floating panel (`328x420` slim or `680x420` dual) directly
    /// into the `38x58` vertical oval mini-capsule (`220ms` zero-reflow GPU morph + landing bounce),
    /// converging to the exact physical capsule coordinates without any end-of-animation jump.
    pub fn enter_mini_capsule_idle(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if self.stage == FloatingStage::MiniCapsuleIdle {
            return;
        }
        if self.shell_morph.is_some_and(|m| m.is_closing_to_idle()) {
            return;
        }
        self.is_focused = false;
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.suppress_hover_until_leave = self.is_pointer_over;
        self.capsule_hover_pop_start = None;
        self.pending_stage_transition = false;
        self.locked_shell_rect = None;
        self.page_transition = None;

        let now = Instant::now();
        let scale = window.scale_factor().max(0.5);
        let cur_h = self.current_visual_height(window);
        let cur_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
            self.dual_width()
        } else {
            self.slim_width()
        };
        let (from_x, from_y, from_w, from_h, from_r) = if let Some(m) = self.shell_morph {
            let (cx_loc, cy_loc, cw, ch, cr, _, _) = m.sample(now);
            (cx_loc, cy_loc, cw, ch, cr)
        } else {
            (0.0, 0.0, cur_w, cur_h, LayoutSpec::WINDOW_RADIUS)
        };

        let phys_cap_w = (CAPSULE_IDLE_WIDTH * scale).round() as i32;
        let phys_cap_h = (CAPSULE_IDLE_HEIGHT * scale).round() as i32;
        let phys_cap_margin = (CAPSULE_DOCK_MARGIN_LOGICAL * scale).round() as i32;
        let phys_overhang = (CAPSULE_OVERHANG_ALLOWANCE_LOGICAL * scale).round() as i32;

        let (target_vis_origin, to_x, to_y, glide_window) = if let (Some(panel_rect), Some(work)) =
            (own_window_visual_rect(), own_window_monitor_work_area())
        {
            let plan = compute_capsule_collapse_plan(
                panel_rect,
                work,
                self.capsule_placement,
                (phys_cap_w, phys_cap_h, phys_cap_margin, phys_overhang),
                scale,
            );
            self.capsule_placement = plan.updated_placement;
            (
                Some((plan.cap_x, plan.cap_y)),
                plan.to_local_x,
                plan.to_local_y,
                plan.glide_window,
            )
        } else {
            (
                None,
                cur_w - CAPSULE_IDLE_WIDTH,
                (cur_h - CAPSULE_IDLE_HEIGHT) * 0.5,
                None,
            )
        };

        self.shell_morph = Some(ShellMorphAnim {
            from_x,
            from_y,
            from_w,
            from_h,
            from_r,
            to_x,
            to_y,
            to_w: CAPSULE_IDLE_WIDTH,
            to_h: CAPSULE_IDLE_HEIGHT,
            to_r: CAPSULE_IDLE_RADIUS,
            inner_w: cur_w,
            inner_h: cur_h,
            fade_content: true,
            glide_window,
            completion: MorphCompletion::ShrinkToCapsuleIdle { target_vis_origin },
            started_at: now,
            duration_ms: MotionSpec::CAPSULE_COLLAPSE_MS,
        });
        self.schedule_animation_frame(window, cx);
        cx.notify();
    }

    /// Returns `true` when resting peacefully in mini-capsule standby with no active animations.
    pub fn is_quiet_capsule_idle(&self) -> bool {
        self.stage == FloatingStage::MiniCapsuleIdle
            && !self.is_pointer_over
            && self.shell_morph.is_none()
            && self.capsule_hover_pop_start.is_none()
            && self.capsule_pulse_start.is_none()
            && self.page_transition.is_none()
    }

    /// Drops transient preview caches and lazy views held while resting in capsule/tray standby.
    pub fn reclaim_idle_caches(&mut self, cx: &mut Context<'_, Self>) -> Option<Arc<Image>> {
        if self.page == ActivePage::History {
            self.settings = None;
        }
        self.history.update(cx, |h, _| h.reclaim_idle_caches())
    }

    /// Expands cleanly from the `38x58` mini-capsule directly into the full slim (`328x420`)
    /// or dual-pane (`680x420`) floating panel using exact local `(from_x, from_y) -> (0, 0)`
    /// coordinates pre-committed prior to `SetWindowPos`, eliminating any first-frame flash.
    pub fn restore_full_panel(
        &mut self,
        allow_expand: bool,
        from_hover: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let now = Instant::now();
        if !from_hover {
            self.is_focused = true;
            self.hover_expanded_panel = false;
        }
        self.hover_entered_at = None;
        self.hover_left_at = None;
        self.capsule_hover_pop_start = None;
        self.capsule_settle_bounce_start = None;

        // If currently morphing back down to the mini-capsule, reverse seamlessly in place.
        if allow_expand
            && self.stage == FloatingStage::FullPanel
            && let Some(m) = self.shell_morph
            && m.is_closing_to_idle()
        {
            self.suppress_hover_until_leave = false;
            let (cx_loc, cy_loc, cw, ch, cr, _, _) = m.sample(now);
            let target_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim()
            {
                self.dual_width()
            } else {
                self.slim_width()
            };
            let target_h = self.base_height();
            if from_hover {
                self.hover_expanded_panel = true;
            }
            self.shell_morph = Some(ShellMorphAnim {
                from_x: cx_loc,
                from_y: cy_loc,
                from_w: cw,
                from_h: ch,
                from_r: cr,
                to_x: 0.0,
                to_y: 0.0,
                to_w: target_w,
                to_h: target_h,
                to_r: LayoutSpec::WINDOW_RADIUS,
                inner_w: target_w,
                inner_h: target_h,
                fade_content: true,
                glide_window: None,
                completion: MorphCompletion::None,
                started_at: now,
                duration_ms: MotionSpec::FULL_EXPAND_MS,
            });
            self.schedule_animation_frame(window, cx);
            cx.notify();
            return;
        }

        let was_standby = self.stage != FloatingStage::FullPanel;
        if !was_standby || !allow_expand || self.pending_stage_transition {
            cx.notify();
            return;
        }

        self.shell_morph = None;
        self.pending_stage_transition = true;
        self.hover_expanded_panel = from_hover;

        let (start_w, start_h, start_r) =
            (CAPSULE_IDLE_WIDTH, CAPSULE_IDLE_HEIGHT, CAPSULE_IDLE_RADIUS);

        let target_w = if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
            self.dual_width()
        } else {
            self.slim_width()
        };
        let target_h = self.base_height();
        let scale = window.scale_factor().max(0.5);
        let win_handle = window.window_handle();
        let phys_w = (target_w * scale).round() as i32;
        let phys_h = (target_h * scale).round() as i32;
        let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;

        let cfg = self.runtime.snapshot_config();
        let (target_panel_origin, from_x, from_y) = if !from_hover
            && cfg.popup_position != WindowPopupPosition::AutoEdge
            && let Some((px_x, px_y)) = compute_popup_visual_origin(PopupPositionInput {
                mode: cfg.popup_position,
                phys_w,
                phys_h,
                margin: phys_margin,
                cursor_pos: cursor_screen_pos(),
                cursor_work_area: cursor_monitor_work_area(),
                remembered_origin: cfg.remembered_window_origin,
                fallback_work_area: own_window_monitor_work_area(),
            }) {
            (Some((px_x, px_y)), 0.0, 0.0)
        } else if let (Some(cap_rect), Some(work)) =
            (own_window_visual_rect(), own_window_monitor_work_area())
        {
            let (px_x, px_y, new_free_offset) = compute_panel_bounds_from_capsule(
                cap_rect,
                work,
                self.capsule_placement,
                self.free_capsule_panel_offset,
                phys_w,
                phys_h,
                phys_margin,
            );
            if new_free_offset.is_some() {
                self.free_capsule_panel_offset = new_free_offset;
            }
            let lx = (cap_rect.0 - px_x) as f32 / scale;
            let ly = (cap_rect.1 - px_y) as f32 / scale;
            (Some((px_x, px_y)), lx, ly)
        } else {
            (None, 0.0, 0.0)
        };

        self.window_geom_task = Some(cx.spawn(async move |this, cx| {
            // Step 1: Pre-commit FullPanel stage and exact `(from_x, from_y)` morph into memory
            // before calling `SetWindowPos`, so the synchronous Win32 `WM_SIZE` repaint renders
            // the capsule silhouette at the exact physical screen coordinates with 0.0px shift.
            let _ = win_handle.update(cx, |_, _, cx| {
                let _ = this.update(cx, |ws, cx| {
                    ws.pending_stage_transition = false;
                    ws.locked_shell_rect = None;
                    ws.stage = FloatingStage::FullPanel;
                    if ws.page == ActivePage::History && ws.history_snapshot_dirty {
                        ws.history_snapshot_dirty = false;
                        ws.history.update(cx, |h, cx| h.refresh_items(cx));
                    }
                    ws.shell_morph = Some(ShellMorphAnim {
                        from_x,
                        from_y,
                        from_w: start_w,
                        from_h: start_h,
                        from_r: start_r,
                        to_x: 0.0,
                        to_y: 0.0,
                        to_w: target_w,
                        to_h: target_h,
                        to_r: LayoutSpec::WINDOW_RADIUS,
                        inner_w: target_w,
                        inner_h: target_h,
                        fade_content: true,
                        glide_window: None,
                        completion: MorphCompletion::None,
                        started_at: Instant::now(),
                        duration_ms: MotionSpec::FULL_EXPAND_MS,
                    });
                });
            });

            // Step 2: Atomically relocate and resize the native HWND in one `SetWindowPos` call.
            sync_native_shadow_region_scaled(scale, LayoutSpec::WINDOW_RADIUS);
            let placed = if let Some((px_x, px_y)) = target_panel_origin {
                apply_own_window_visual_bounds(px_x, px_y, phys_w, phys_h, None)
            } else {
                resize_own_window_clamped(phys_w, phys_h, None, phys_margin).is_some()
            };
            if !placed {
                let _ = win_handle.update(cx, |_, window, _| {
                    resize_visual_window(window, target_w, target_h);
                });
            }

            // Step 3: Activate focus (when non-hover) and kick off VSync animation frames.
            let _ = win_handle.update(cx, |_, window, cx| {
                if !from_hover {
                    window.activate_window();
                }
                let _ = this.update(cx, |ws, cx| {
                    if !from_hover {
                        if ws.page == ActivePage::Settings {
                            if let Some(settings) = &ws.settings {
                                settings.update(cx, |s, cx| s.focus_self(window, cx));
                            }
                        } else {
                            ws.history.update(cx, |h, cx| h.focus_search(window, cx));
                        }
                    }
                    ws.schedule_animation_frame(window, cx);
                    cx.notify();
                });
                window.refresh();
            });
        }));
    }

    pub fn tick_capsule_hover(
        &mut self,
        now: Instant,
        effective_over: Option<bool>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if is_blind_dragging() {
            return false;
        }
        let mut left_window = false;
        if let Some(over) = effective_over
            && self.is_pointer_over != over
        {
            self.is_pointer_over = over;
            if over {
                if !self.suppress_hover_until_leave {
                    self.hover_entered_at = Some(now);
                    self.hover_left_at = None;
                    if self.stage == FloatingStage::MiniCapsuleIdle
                        && !self.pending_stage_transition
                    {
                        self.capsule_hover_pop_start = Some(now);
                        self.capsule_settle_bounce_start = None;
                        self.schedule_animation_frame(window, cx);
                    } else if self.stage == FloatingStage::FullPanel
                        && self.capsule_expand_trigger == CapsuleExpandTrigger::Hover
                        && self.shell_morph.is_some_and(|m| m.is_closing_to_idle())
                    {
                        self.restore_full_panel(true, true, window, cx);
                    }
                }
            } else {
                left_window = true;
                self.suppress_hover_until_leave = false;
                self.hover_left_at = Some(now);
                self.hover_entered_at = None;
                if self.stage == FloatingStage::MiniCapsuleIdle {
                    self.capsule_hover_pop_start = None;
                }
            }
            cx.notify();
        }

        if self.pending_stage_transition {
            return left_window;
        }

        match self.stage {
            FloatingStage::MiniCapsuleIdle => {
                if self.capsule_expand_trigger == CapsuleExpandTrigger::Hover
                    && self.is_pointer_over
                    && !self.suppress_hover_until_leave
                    && let Some(entered) = self.hover_entered_at
                    && now.duration_since(entered)
                        >= Duration::from_millis(MotionSpec::CAPSULE_HOVER_OPEN_MS)
                {
                    self.restore_full_panel(true, true, window, cx);
                }
            }
            FloatingStage::FullPanel => {
                let already_closing = self.shell_morph.is_some_and(|m| m.is_closing_to_idle());
                let editing = self.history.read(cx).is_editing_inline();
                if self.hover_expanded_panel
                    && !self.window_pinned
                    && !self.is_focused
                    && !self.is_on_settings()
                    && !editing
                    && !already_closing
                    && !self.is_pointer_over
                    && let Some(left) = self.hover_left_at
                    && now.duration_since(left) >= Duration::from_millis(CAPSULE_LEAVE_COLLAPSE_MS)
                {
                    self.enter_mini_capsule_idle(window, cx);
                }
            }
        }
        left_window
    }

    pub fn refresh_events(
        &mut self,
        history_changed: bool,
        config_changed: bool,
        update_changed: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if config_changed {
            let cfg = self.runtime.snapshot_config();
            self.capsule_expand_trigger = cfg.capsule_expand_trigger;
            self.sync_theme_transition(window, cx);
            let next_typo_sig = TypographySignature::from_config(&cfg);
            if next_typo_sig != self.active_typo_sig {
                self.active_typo_sig = next_typo_sig;
                sync_component_theme(&self.rendered_palette, &cfg, Some(window), cx);
            }
            let next_scale_pct = cfg.normalized_ui_scale_percent();
            if next_scale_pct != self.active_ui_scale_percent {
                self.active_ui_scale_percent = next_scale_pct;
                if self.stage == FloatingStage::FullPanel {
                    let target_w =
                        if self.page == ActivePage::Settings || !self.history.read(cx).is_slim() {
                            self.dual_width()
                        } else {
                            self.slim_width()
                        };
                    let target_h = self.base_height();
                    self.schedule_clamped_resize(target_w, target_h, None, false, window, cx);
                }
            }
            self.history.update(cx, |view, cx| {
                view.refresh_locale_placeholders(window, cx);
                view.refresh_items(cx);
            });
            if let Some(settings) = &self.settings {
                settings.update(cx, |view, cx| {
                    view.refresh_locale_placeholders(window, cx);
                });
            }
        }

        if history_changed {
            if self.stage == FloatingStage::MiniCapsuleIdle {
                self.history_snapshot_dirty = true;
                self.capsule_pulse_start = Some(Instant::now());
                self.schedule_animation_frame(window, cx);
            } else if self.page == ActivePage::Settings {
                self.history_snapshot_dirty = true;
                if let Some(settings) = &self.settings {
                    settings.update(cx, |view, cx| {
                        view.refresh_active_tab_metrics();
                        cx.notify();
                    });
                }
            } else {
                self.history_snapshot_dirty = false;
                self.history.update(cx, |view, cx| {
                    view.refresh_items(cx);
                });
            }
        } else if update_changed {
            self.history.update(cx, |_, cx| cx.notify());
            if let Some(settings) = &self.settings {
                settings.update(cx, |_, cx| cx.notify());
            }
        } else if self.page == ActivePage::Settings
            && let Some(settings) = &self.settings
        {
            settings.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }
}

impl Render for AppWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let now = Instant::now();
        if !self.has_active_animations() {
            let cfg = self.runtime.snapshot_config();
            let resolved = ThemeSignature::from_config(&cfg, window.appearance());
            if resolved != self.active_theme_sig && self.theme_transition.is_none() {
                self.sync_theme_transition(window, cx);
            }
        }

        self.schedule_animation_frame(window, cx);

        let palette = self.rendered_palette.clone();
        let is_capsule_mode = self.stage == FloatingStage::MiniCapsuleIdle;

        let morph_sample = self.shell_morph.map(|m| (m, m.sample(now)));
        let locked_rect = self.locked_shell_rect;

        let capsule_scale = if self.stage == FloatingStage::MiniCapsuleIdle {
            if let Some(pop_start) = self.capsule_hover_pop_start {
                let t = (now.saturating_duration_since(pop_start).as_secs_f32() * 1000.0
                    / MotionSpec::CAPSULE_HOVER_SPRING_MS)
                    .clamp(0.0, 1.0);
                1.0 + (MotionSpec::CAPSULE_HOVER_ICON_SCALE - 1.0) * spring_overshoot(t)
            } else if let Some(bounce_start) = self.capsule_settle_bounce_start {
                let ms = now.saturating_duration_since(bounce_start).as_secs_f32() * 1000.0;
                if ms < MotionSpec::CAPSULE_SETTLE_DOWN_MS {
                    let p = ease_out_expo_cubic(
                        (ms / MotionSpec::CAPSULE_SETTLE_DOWN_MS).clamp(0.0, 1.0),
                    );
                    lerp_f32(1.0, MotionSpec::CAPSULE_SETTLE_MIN_SCALE, p)
                } else {
                    let p = ease_out_expo_cubic(
                        ((ms - MotionSpec::CAPSULE_SETTLE_DOWN_MS)
                            / MotionSpec::CAPSULE_SETTLE_UP_MS)
                            .clamp(0.0, 1.0),
                    );
                    lerp_f32(MotionSpec::CAPSULE_SETTLE_MIN_SCALE, 1.0, p)
                }
            } else {
                1.0
            }
        } else {
            1.0
        };

        let morph_content_opacity = match morph_sample {
            Some((m, (_, _, _, _, _, p, _))) if m.fade_content => {
                if m.is_closing_to_idle() {
                    (1.0 - p * 1.35).clamp(0.0, 1.0)
                } else {
                    (0.22 + p * 0.78).clamp(0.0, 1.0)
                }
            }
            _ => 1.0,
        };

        let capsule_pulse_strength = if self.stage == FloatingStage::MiniCapsuleIdle {
            self.capsule_pulse_start.map_or(0.0, |start| {
                let t = (now.saturating_duration_since(start).as_secs_f32() * 1000.0
                    / CAPSULE_PULSE_MS)
                    .clamp(0.0, 1.0);
                if t < 0.25 {
                    t / 0.25
                } else {
                    1.0 - (t - 0.25) / 0.75
                }
            })
        } else {
            0.0
        };

        let body: AnyElement = match self.stage {
            FloatingStage::MiniCapsuleIdle => {
                let act = Rc::clone(&self.on_action);
                render_idle_mini_capsule(
                    capsule_scale,
                    1.0,
                    capsule_pulse_strength,
                    &palette,
                    Rc::new(move || act(ShellAction::CapsuleExpandFull)),
                )
            }
            FloatingStage::FullPanel => {
                let base_content = match self.page {
                    ActivePage::History => self.history.clone().into_any_element(),
                    ActivePage::Settings => self.settings.clone().map_or_else(
                        || self.history.clone().into_any_element(),
                        |s| s.into_any_element(),
                    ),
                };
                let content_with_morph = if let Some((m, _)) = morph_sample {
                    div()
                        .w(px(m.inner_w))
                        .h(px(m.inner_h))
                        .flex_shrink_0()
                        .opacity(morph_content_opacity)
                        .child(base_content)
                        .into_any_element()
                } else {
                    base_content
                };
                if let Some(tr) = self.page_transition {
                    let p = tr.eased_progress(now);
                    let offset_x = if tr.to_settings {
                        lerp_f32(MotionSpec::SETTINGS_ENTER_SLIDE_X, 0.0, p)
                    } else {
                        lerp_f32(MotionSpec::SETTINGS_EXIT_SLIDE_X, 0.0, p)
                    };
                    div()
                        .relative()
                        .left(px(offset_x))
                        .size_full()
                        .opacity(p)
                        .child(content_with_morph)
                        .into_any_element()
                } else {
                    content_with_morph
                }
            }
        };

        let shell_radius = if let Some((_, (_, _, _, _, r, _, _))) = morph_sample {
            r
        } else {
            match self.stage {
                FloatingStage::MiniCapsuleIdle => 999.0,
                FloatingStage::FullPanel => LayoutSpec::WINDOW_RADIUS,
            }
        };

        let capsule_glass = if is_capsule_mode {
            Some(capsule_liquid_glass_style(
                palette.is_dark,
                self.is_pointer_over,
                is_blind_dragging(),
                capsule_pulse_strength,
            ))
        } else {
            None
        };

        let shell_shadows = capsule_glass
            .as_ref()
            .map_or_else(|| palette.window_shadows(), |glass| glass.shadows.clone());
        let typo = Typography::from_config(&self.runtime.snapshot_config());

        let mut shell_el = div()
            .id("clipboardx-window-shell")
            .font_family(typo.ui_font.clone())
            .rounded(px(shell_radius))
            .bg(if let Some(glass) = capsule_glass {
                glass.bg
            } else {
                palette.bg_window.into()
            })
            .shadow(shell_shadows)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &gpui_kit::MouseDownEvent, _, _| {
                    this.drag.on_mouse_down(ev.position);
                }),
            )
            .on_mouse_move(cx.listener(|this, ev, window, _| {
                this.drag.on_mouse_move(ev, window);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.finish_blind_drag(window);
                }),
            )
            .child(
                div()
                    .size_full()
                    .rounded(px(shell_radius))
                    .overflow_hidden()
                    .child(body),
            )
            .when(
                !is_capsule_mode && locked_rect.is_none() && morph_sample.is_none(),
                |el| el.children(window_resize_handles()),
            );

        // Direct native WM_MOUSEMOVE / toolkit hover listener: wakes capsule expansion with 0ms
        // latency instead of waiting for the 60ms background poll (and remains 100% immune to
        // Windows UIPI `GetCursorPos` restrictions when an elevated app holds foreground focus).
        shell_el = shell_el.on_hover(cx.listener(|this, hovered: &bool, window, cx| {
            let now = Instant::now();
            if *hovered {
                if this.stage == FloatingStage::MiniCapsuleIdle {
                    this.is_pointer_over = true;
                    if !this.suppress_hover_until_leave
                        && !this.pending_stage_transition
                        && !is_blind_dragging()
                    {
                        this.hover_entered_at = Some(now);
                        this.hover_left_at = None;
                        this.capsule_hover_pop_start = Some(now);
                        this.capsule_settle_bounce_start = None;
                        this.schedule_animation_frame(window, cx);
                        if this.capsule_expand_trigger == CapsuleExpandTrigger::Hover {
                            let win_handle = window.window_handle();
                            cx.spawn(async move |weak, cx| {
                                cx.background_executor()
                                    .timer(Duration::from_millis(MotionSpec::CAPSULE_HOVER_OPEN_MS))
                                    .await;
                                let _ = win_handle.update(cx, |_, window, cx| {
                                    let _ = weak.update(cx, |ws, cx| {
                                        if ws.stage == FloatingStage::MiniCapsuleIdle
                                            && ws.is_pointer_over
                                            && !ws.suppress_hover_until_leave
                                            && !ws.pending_stage_transition
                                            && !is_blind_dragging()
                                            && ws.capsule_expand_trigger
                                                == CapsuleExpandTrigger::Hover
                                        {
                                            ws.restore_full_panel(true, true, window, cx);
                                        }
                                    });
                                });
                            })
                            .detach();
                        }
                        cx.notify();
                    }
                } else if !this.is_pointer_over {
                    this.is_pointer_over = true;
                    this.hover_entered_at = Some(now);
                    this.hover_left_at = None;
                    cx.notify();
                }
            } else if this.stage == FloatingStage::MiniCapsuleIdle {
                this.is_pointer_over = false;
                this.suppress_hover_until_leave = false;
                this.hover_left_at = Some(now);
                this.hover_entered_at = None;
                this.capsule_hover_pop_start = None;
                cx.notify();
            } else {
                #[cfg(not(target_os = "windows"))]
                if this.is_pointer_over {
                    this.is_pointer_over = false;
                    this.suppress_hover_until_leave = false;
                    this.hover_left_at = Some(now);
                    this.hover_entered_at = None;
                    cx.notify();
                }
            }
        }));

        if let Some((lx, ly, lw, lh)) = locked_rect {
            shell_el = shell_el
                .absolute()
                .left(px(WINDOW_SHADOW_MARGIN + lx))
                .top(px(WINDOW_SHADOW_MARGIN + ly))
                .w(px(lw))
                .h(px(lh));
        } else if let Some((_, (mx, my, mw, mh, _, _, _))) = morph_sample {
            shell_el = shell_el
                .absolute()
                .left(px(WINDOW_SHADOW_MARGIN + mx))
                .top(px(WINDOW_SHADOW_MARGIN + my))
                .w(px(mw))
                .h(px(mh));
        } else {
            shell_el = shell_el.relative().size_full();
        }

        div()
            .id("clipboardx-shadow-host")
            .relative()
            .size_full()
            .p(px(WINDOW_SHADOW_MARGIN))
            .bg(gpui_kit::transparent_black())
            .on_mouse_move(cx.listener(|this, ev, window, _| {
                this.drag.on_mouse_move(ev, window);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, _| {
                    this.finish_blind_drag(window);
                }),
            )
            .child(shell_el)
    }
}

fn window_resize_handles() -> Vec<AnyElement> {
    const EDGE: f32 = 4.0;
    const CORNER: f32 = 10.0;

    vec![
        resize_handle(
            "resize-n",
            WindowResizeEdge::Top,
            ResizeEdge::Top,
            CursorStyle::ResizeUpDown,
            |d| d.top_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE)),
        ),
        resize_handle(
            "resize-s",
            WindowResizeEdge::Bottom,
            ResizeEdge::Bottom,
            CursorStyle::ResizeUpDown,
            |d| d.bottom_0().left(px(CORNER)).right(px(CORNER)).h(px(EDGE)),
        ),
        resize_handle(
            "resize-w",
            WindowResizeEdge::Left,
            ResizeEdge::Left,
            CursorStyle::ResizeLeftRight,
            |d| d.left_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE)),
        ),
        resize_handle(
            "resize-e",
            WindowResizeEdge::Right,
            ResizeEdge::Right,
            CursorStyle::ResizeLeftRight,
            |d| d.right_0().top(px(CORNER)).bottom(px(CORNER)).w(px(EDGE)),
        ),
        resize_handle(
            "resize-nw",
            WindowResizeEdge::TopLeft,
            ResizeEdge::TopLeft,
            CursorStyle::ResizeUpLeftDownRight,
            |d| d.top_0().left_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-ne",
            WindowResizeEdge::TopRight,
            ResizeEdge::TopRight,
            CursorStyle::ResizeUpRightDownLeft,
            |d| d.top_0().right_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-sw",
            WindowResizeEdge::BottomLeft,
            ResizeEdge::BottomLeft,
            CursorStyle::ResizeUpRightDownLeft,
            |d| d.bottom_0().left_0().size(px(CORNER)),
        ),
        resize_handle(
            "resize-se",
            WindowResizeEdge::BottomRight,
            ResizeEdge::BottomRight,
            CursorStyle::ResizeUpLeftDownRight,
            |d| d.bottom_0().right_0().size(px(CORNER)),
        ),
    ]
}

fn resize_handle(
    id: &'static str,
    native_edge: WindowResizeEdge,
    gpui_edge: ResizeEdge,
    cursor: CursorStyle,
    position: impl FnOnce(gpui_kit::Stateful<gpui_kit::Div>) -> gpui_kit::Stateful<gpui_kit::Div>,
) -> AnyElement {
    position(div().id(id).absolute().cursor(cursor))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            #[cfg(target_os = "windows")]
            {
                let _ = (window, gpui_edge);
                begin_native_window_resize(native_edge);
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = native_edge;
                window.start_window_resize(gpui_edge);
            }
        })
        .into_any_element()
}

/// Coordinates the single resident borderless floating window, custom shadow passthrough,
/// docked oval capsule hover/expand lifecycle, non-activating
/// reusable smart hover preview popup, custom GPUI tray context menu, dual-mode hotkeys, and live UI sync.
pub struct ShellController {
    runtime: Rc<AppRuntime>,
    active_window: Option<(AnyWindowHandle, Entity<AppWorkspaceView>)>,
    tray_menu_window: Option<(AnyWindowHandle, Instant)>,
    hover_preview_window: Option<(AnyWindowHandle, Entity<HoverPreviewPopupView>)>,
    hover_preview_visible: bool,
    hover_preview_active_target: Option<HoverPreviewTarget>,
    hover_preview_last_req: Option<HoverPreviewRequest>,
    hover_preview_last_shown_at: Option<Instant>,
    hover_preview_pending: Option<(HoverPreviewRequest, Instant)>,
    hover_preview_leave_at: Option<Instant>,
    hover_preview_keyboard_pinned: bool,
    action_rx: mpsc::Receiver<ShellAction>,
    action_tx: mpsc::Sender<ShellAction>,
    tray_menu_rx: mpsc::Receiver<TrayAction>,
    tray_menu_tx: mpsc::Sender<TrayAction>,
    pin_stickers: Vec<(u64, AnyWindowHandle, Entity<PinStickerView>)>,
    pin_sticker_seq: u64,
    pin_close_rx: mpsc::Receiver<u64>,
    pin_close_tx: mpsc::Sender<u64>,
    wake_drain: Rc<dyn Fn()>,
    last_window_focused: bool,
    awaiting_initial_focus: bool,
    panel_opened_at: Option<Instant>,
    blur_started_at: Option<Instant>,
    suppress_focus_expand_until: Option<Instant>,
    suppress_blur_until: Option<Instant>,
    quiet_idle_since: Option<Instant>,
    idle_reclaimed: bool,
    startup_trim_at: Option<Instant>,
}

impl ShellController {
    /// Launches the background OS event pump and displays the initial popup window
    /// (or parks silently in capsule/tray standby when `--minimized` is passed at OS login).
    pub fn start(runtime: Rc<AppRuntime>, start_minimized: bool, cx: &mut App) {
        let (action_tx, action_rx) = mpsc::channel();
        let (tray_menu_tx, tray_menu_rx) = mpsc::channel();
        let (pin_close_tx, pin_close_rx) = mpsc::channel();
        let controller = Rc::new(RefCell::new(Self {
            runtime,
            active_window: None,
            tray_menu_window: None,
            hover_preview_window: None,
            hover_preview_visible: false,
            hover_preview_active_target: None,
            hover_preview_last_req: None,
            hover_preview_last_shown_at: None,
            hover_preview_pending: None,
            hover_preview_leave_at: None,
            hover_preview_keyboard_pinned: false,
            action_rx,
            action_tx,
            tray_menu_rx,
            tray_menu_tx,
            pin_stickers: Vec::new(),
            pin_sticker_seq: 0,
            pin_close_rx,
            pin_close_tx,
            wake_drain: Rc::new(|| {}),
            last_window_focused: false,
            awaiting_initial_focus: false,
            panel_opened_at: None,
            blur_started_at: None,
            suppress_focus_expand_until: None,
            suppress_blur_until: Some(Instant::now() + Duration::from_millis(400)),
            quiet_idle_since: None,
            idle_reclaimed: false,
            startup_trim_at: Some(Instant::now() + Duration::from_millis(450)),
        }));

        // Zero-latency microtask dispatcher: wakes immediately on UI hover/tab/click actions
        // without waiting for the background OS polling loop or risking RefCell re-entrancy.
        let async_app = cx.to_async();
        let wake_ctrl = Rc::clone(&controller);
        let wake_pending = Rc::new(Cell::new(false));
        let wake_drain: Rc<dyn Fn()> = Rc::new(move || {
            if wake_pending.replace(true) {
                return;
            }
            let ctrl = Rc::clone(&wake_ctrl);
            let flag = Rc::clone(&wake_pending);
            async_app
                .spawn(async move |cx| {
                    flag.set(false);
                    cx.update(|cx| {
                        ctrl.borrow_mut().drain_pending_actions(cx);
                    });
                })
                .detach();
        });
        controller.borrow_mut().wake_drain = wake_drain;

        if start_minimized {
            let blur_mode = controller.borrow().runtime.snapshot_config().blur_behavior;
            if blur_mode == WindowBlurBehavior::DockRightCapsule {
                controller.borrow_mut().show_panel(cx);
                controller.borrow_mut().last_window_focused = false;
                controller.borrow_mut().awaiting_initial_focus = false;
                controller.borrow_mut().panel_opened_at = None;
                controller.borrow_mut().suppress_focus_expand_until =
                    Some(Instant::now() + Duration::from_millis(800));
                controller.borrow_mut().enter_standby_for_config(cx);
            }
        } else {
            controller.borrow_mut().show_panel(cx);
        }

        let pump_ctrl = Rc::clone(&controller);
        cx.spawn(async move |cx| {
            loop {
                let interval = cx.update(|cx| pump_ctrl.borrow().recommended_poll_interval(cx));
                cx.background_executor().timer(interval).await;

                cx.update(|cx| {
                    pump_ctrl.borrow_mut().tick(cx);
                });
            }
        })
        .detach();
    }

    fn is_quiet_standby(&self, cx: &App) -> bool {
        if self.tray_menu_window.is_some()
            || self.hover_preview_visible
            || self.hover_preview_pending.is_some()
            || is_blind_dragging()
        {
            return false;
        }
        let needs_hotkey_poll = self
            .runtime
            .trigger_sm
            .lock()
            .map(|sm| sm.needs_modifier_polling())
            .unwrap_or(false);
        if needs_hotkey_poll {
            return false;
        }
        match &self.active_window {
            None => true,
            Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
        }
    }

    fn recommended_poll_interval(&self, cx: &App) -> Duration {
        if self.is_quiet_standby(cx) {
            Duration::from_millis(60)
        } else if self.hover_preview_pending.is_some()
            || self.hover_preview_leave_at.is_some()
            || is_blind_dragging()
        {
            Duration::from_millis(16)
        } else {
            Duration::from_millis(32)
        }
    }

    fn close_tray_menu(&mut self, cx: &mut App) {
        if let Some((handle, _)) = self.tray_menu_window.take() {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
        reset_transient_popup_hwnd();
    }

    fn is_pointer_over_hover_preview(&self, cx: &App) -> bool {
        if !self.hover_preview_visible {
            return false;
        }
        if let Some(over) = is_cursor_over_hover_preview() {
            return over;
        }
        self.hover_preview_window
            .as_ref()
            .is_some_and(|(_, view)| view.read(cx).is_pointer_inside())
    }

    /// Hides the hover preview popup without destroying its OS window or GPU swapchain
    /// on Windows so hovering the next item displays instantaneously (< 1ms).
    fn close_hover_preview(&mut self, cx: &mut App) {
        self.hover_preview_active_target = None;
        self.hover_preview_last_req = None;
        self.hover_preview_pending = None;
        self.hover_preview_leave_at = None;
        self.hover_preview_keyboard_pinned = false;
        if let Some((handle, view)) = &self.hover_preview_window {
            let view = view.clone();
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |v, _| v.clear_pointer_inside());
            });
        }
        if !self.hover_preview_visible {
            return;
        }
        self.hover_preview_visible = false;
        #[cfg(target_os = "windows")]
        {
            let _ = cx;
            hide_hover_preview_popup();
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Some((handle, _)) = self.hover_preview_window.take() {
                let _ = handle.update(cx, |_, window, _| {
                    window.remove_window();
                });
            }
            reset_hover_preview_popup_hwnd();
        }
    }

    /// Permanently tears down the cached hover preview popup window on application quit or standby.
    fn destroy_hover_preview(&mut self, cx: &mut App) {
        self.hover_preview_active_target = None;
        self.hover_preview_last_req = None;
        self.hover_preview_pending = None;
        self.hover_preview_leave_at = None;
        self.hover_preview_keyboard_pinned = false;
        self.hover_preview_visible = false;
        if let Some((handle, _)) = self.hover_preview_window.take() {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
        reset_hover_preview_popup_hwnd();
    }

    fn request_hover_preview(&mut self, req_opt: Option<HoverPreviewRequest>, cx: &mut App) {
        match req_opt {
            Some(req) => {
                self.hover_preview_leave_at = None;
                self.hover_preview_keyboard_pinned = req.immediate;
                if self.hover_preview_visible
                    && self.hover_preview_active_target == Some(req.target)
                    && self.hover_preview_last_req.is_some_and(|prev| {
                        (prev.row_visual_center_y - req.row_visual_center_y).abs() < 1.0
                    })
                {
                    return;
                }
                if req.immediate {
                    self.hover_preview_pending = None;
                    self.show_hover_preview_now(req, cx);
                } else if self.hover_preview_visible {
                    let now = Instant::now();
                    let cooled_down = self.hover_preview_last_shown_at.is_none_or(|last| {
                        now.saturating_duration_since(last)
                            >= Duration::from_millis(HOVER_SCRUB_COALESCE_MS)
                    });
                    if cooled_down {
                        self.hover_preview_pending = None;
                        self.show_hover_preview_now(req, cx);
                    } else {
                        self.hover_preview_pending = Some((req, now));
                    }
                } else {
                    self.hover_preview_pending = Some((req, Instant::now()));
                }
            }
            None => {
                self.hover_preview_pending = None;
                if self.hover_preview_visible && !self.is_pointer_over_hover_preview(cx) {
                    self.hover_preview_keyboard_pinned = false;
                    self.hover_preview_leave_at = Some(Instant::now());
                }
            }
        }
    }

    fn poll_hover_preview_lifecycle(&mut self, now: Instant, cx: &mut App) {
        if is_blind_dragging() {
            self.close_hover_preview(cx);
            return;
        }
        let pending_delay_ms = if self.hover_preview_visible {
            HOVER_SCRUB_COALESCE_MS
        } else {
            HOVER_OPEN_DEBOUNCE_MS
        };
        if let Some((req, queued_at)) = self.hover_preview_pending
            && now.saturating_duration_since(queued_at) >= Duration::from_millis(pending_delay_ms)
        {
            self.hover_preview_pending = None;
            self.show_hover_preview_now(req, cx);
            return;
        }
        if !self.hover_preview_visible {
            return;
        }
        let over_preview = self.is_pointer_over_hover_preview(cx);
        if over_preview {
            self.hover_preview_leave_at = None;
            self.hover_preview_keyboard_pinned = false;
            return;
        }
        let action = next_hover_bridge_action(
            self.hover_preview_leave_at,
            self.hover_preview_keyboard_pinned,
            over_preview,
            is_cursor_over_own_window().unwrap_or(true),
            now,
        );
        match action {
            HoverBridgeAction::KeepOpen => {}
            HoverBridgeAction::ArmGraceTimer(at) => {
                self.hover_preview_leave_at = Some(at);
            }
            HoverBridgeAction::CloseNow => {
                self.close_hover_preview(cx);
            }
        }
    }

    fn show_hover_preview_now(&mut self, req: HoverPreviewRequest, cx: &mut App) {
        if self.tray_menu_window.is_some() {
            return;
        }
        let Some((main_handle, ws_entity)) = self.active_window.as_ref().cloned() else {
            self.close_hover_preview(cx);
            return;
        };

        let mut scale = 1.0_f32;
        let mut main_bounds_opt: Option<Bounds<gpui_kit::Pixels>> = None;
        let mut content_opt = None;
        let mut blocked = false;
        let ok = main_handle
            .update(cx, |_, win, cx| {
                scale = win.scale_factor();
                main_bounds_opt = Some(win.bounds());
                ws_entity.update(cx, |ws, cx| {
                    if ws.is_morphing_or_locked()
                        || ws.is_on_settings()
                        || ws.stage != FloatingStage::FullPanel
                        || !ws.history.read(cx).is_slim()
                    {
                        blocked = true;
                        return;
                    }
                    content_opt = ws
                        .history
                        .update(cx, |h, _| h.resolve_hover_preview_content(req.target));
                });
            })
            .is_ok();
        if !ok || blocked {
            self.close_hover_preview(cx);
            return;
        }
        let Some(content) = content_opt else {
            self.close_hover_preview(cx);
            return;
        };

        let geom = compute_spec_geometry(&content);
        let row_center_y = if let Some((_, main_t, _, main_b)) = own_window_visual_rect() {
            let computed = main_t + (req.row_visual_center_y * scale).round() as i32;
            computed.clamp(main_t + 20, (main_b - 20).max(main_t + 20))
        } else {
            cursor_screen_y().unwrap_or(300)
        };

        let placement = HoverPopupPlacement {
            phys_canvas_w: (HOVER_POPUP_CANVAS_WIDTH * scale).round() as i32,
            phys_canvas_h: (HOVER_POPUP_CANVAS_HEIGHT * scale).round() as i32,
            phys_card_w: (geom.card_w * scale).round() as i32,
            phys_card_h: (geom.card_h * scale).round() as i32,
            phys_card_radius: (HOVER_CARD_RADIUS * scale).round() as i32,
            phys_shadow_margin: (WINDOW_SHADOW_MARGIN * scale).round() as i32,
            phys_row_center_y: row_center_y,
            gap_phys: (HOVER_CARD_GAP * scale).round() as i32,
        };

        let pad = WINDOW_SHADOW_MARGIN * 2.0;
        let total_w = HOVER_POPUP_CANVAS_WIDTH + pad;
        let total_h = HOVER_POPUP_CANVAS_HEIGHT + pad;

        if let Some((handle, view)) = &self.hover_preview_window {
            let view = view.clone();
            let animate_entrance = !self.hover_preview_visible;
            let on_left = position_hover_preview_popup(placement);
            let spec = HoverPreviewSpec {
                content: content.clone(),
                geometry: geom,
                opened_on_left: on_left,
            };
            #[cfg(not(target_os = "windows"))]
            let non_win_bounds = main_bounds_opt.map(|mb| {
                compute_logical_popup_bounds(
                    mb,
                    req.row_visual_center_y,
                    geom.card_w,
                    total_w,
                    total_h,
                )
            });
            let ok = handle
                .update(cx, |_, win, cx| {
                    #[cfg(not(target_os = "windows"))]
                    if let Some((b, left_side)) = non_win_bounds {
                        view.update(cx, |v, cx| {
                            let mut adjusted = spec.clone();
                            adjusted.opened_on_left = left_side;
                            v.update_spec(adjusted, animate_entrance, win, cx);
                        });
                        let _ = b;
                        return;
                    }
                    view.update(cx, |v, cx| v.update_spec(spec, animate_entrance, win, cx));
                })
                .is_ok();
            if ok {
                self.hover_preview_visible = true;
                self.hover_preview_active_target = Some(req.target);
                self.hover_preview_last_req = Some(req);
                self.hover_preview_last_shown_at = Some(Instant::now());
                return;
            }
            self.hover_preview_window = None;
            self.hover_preview_visible = false;
            reset_hover_preview_popup_hwnd();
        }

        let (bounds, initial_on_left) =
            if let Some((main_l, main_t, main_r, main_b)) = own_window_visual_rect() {
                let inv_scale = 1.0 / scale.max(0.5);
                let fits_left = main_l as f32 * inv_scale - HOVER_CARD_GAP - geom.card_w >= 4.0;
                let (vis_x, on_left) = if fits_left {
                    (
                        main_l as f32 * inv_scale - HOVER_CARD_GAP - HOVER_POPUP_CANVAS_WIDTH,
                        true,
                    )
                } else {
                    (main_r as f32 * inv_scale + HOVER_CARD_GAP, false)
                };
                let anchor_y = row_center_y.clamp(main_t, main_b) as f32 * inv_scale;
                let vis_y = (anchor_y - HOVER_POPUP_CANVAS_HEIGHT * 0.5).max(4.0);
                (
                    WindowBounds::Windowed(Bounds::new(
                        point(
                            px(vis_x - WINDOW_SHADOW_MARGIN),
                            px(vis_y - WINDOW_SHADOW_MARGIN),
                        ),
                        size(px(total_w), px(total_h)),
                    )),
                    on_left,
                )
            } else if let Some(mb) = main_bounds_opt {
                let (b, on_left) = compute_logical_popup_bounds(
                    mb,
                    req.row_visual_center_y,
                    geom.card_w,
                    total_w,
                    total_h,
                );
                (WindowBounds::Windowed(b), on_left)
            } else {
                (
                    WindowBounds::centered(size(px(total_w), px(total_h)), cx),
                    true,
                )
            };

        let options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: None,
            focus: false,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            inactive_frame_interval: None,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let runtime = Rc::clone(&self.runtime);
        let mut built_view: Option<Entity<HoverPreviewPopupView>> = None;
        let initial_spec = HoverPreviewSpec {
            content,
            geometry: geom,
            opened_on_left: initial_on_left,
        };
        let opened = cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| HoverPreviewPopupView::new(runtime, initial_spec, window, cx));
            built_view = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        if let (Ok(handle), Some(view)) = (opened, built_view) {
            #[cfg(target_os = "windows")]
            {
                let on_left = position_hover_preview_popup(placement);
                if on_left != initial_on_left {
                    let _ = handle.update(cx, |_, _, cx| {
                        view.update(cx, |v, cx| v.set_opened_on_left(on_left, cx));
                    });
                }
            }
            self.hover_preview_window = Some((handle.into(), view));
            self.hover_preview_visible = true;
            self.hover_preview_active_target = Some(req.target);
            self.hover_preview_last_req = Some(req);
            self.hover_preview_last_shown_at = Some(Instant::now());
        }
    }

    fn open_tray_menu(&mut self, anchor_x: i32, anchor_y: i32, cx: &mut App) {
        self.close_hover_preview(cx);
        self.close_tray_menu(cx);

        let pad = WINDOW_SHADOW_MARGIN * 2.0;
        let bounds = WindowBounds::centered(
            size(px(TRAY_MENU_WIDTH + pad), px(TRAY_MENU_HEIGHT + pad)),
            cx,
        );
        let options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let runtime = Rc::clone(&self.runtime);
        let tx = self.tray_menu_tx.clone();
        let wake_tray = Rc::clone(&self.wake_drain);
        let opened = cx.open_window(options, |window, cx| {
            let scale = window.scale_factor();
            let phys_w = (TRAY_MENU_WIDTH * scale).round() as i32;
            let phys_h = (TRAY_MENU_HEIGHT * scale).round() as i32;
            let phys_margin = (WINDOW_SHADOW_MARGIN * scale).round() as i32;
            cx.spawn(async move |_| {
                configure_transient_popup_window(anchor_x, anchor_y, phys_w, phys_h, phys_margin);
            })
            .detach();

            let view = cx.new(|cx| {
                TrayMenuView::new(
                    runtime,
                    Rc::new(move |act| {
                        let _ = tx.send(act);
                        wake_tray();
                    }),
                    window,
                    cx,
                )
            });
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        match opened {
            Ok(handle) => {
                self.tray_menu_window = Some((handle.into(), Instant::now()));
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to open custom tray context menu");
            }
        }
    }

    fn open_pin_sticker(&mut self, item_id: ClipItemId, cx: &mut App) {
        self.close_hover_preview(cx);
        let Ok(item) = self.runtime.service.get_item(item_id) else {
            return;
        };
        let prepared = PreparedPreview::from_item(&item);

        let (image, image_dims) = if item.summary.kind == ClipKind::Image {
            let dims = (prepared.image_dims.0 as u32, prepared.image_dims.1 as u32);
            let full_img = item
                .blob_ref
                .as_deref()
                .and_then(|hash| self.runtime.service.store().blobs().get_bytes(hash).ok())
                .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
            if let Some(img) = full_img {
                (Some(img), dims)
            } else if let Some(thumb) = self.runtime.get_or_load_image_thumb(item_id) {
                (Some(thumb.image), (thumb.orig_w, thumb.orig_h))
            } else {
                (None, dims)
            }
        } else if item.summary.subtype == SmartSubtype::Base64 {
            (load_data_uri_image(item.full_text.trim()), (0, 0))
        } else {
            (None, (0, 0))
        };

        let (base_w, base_h) = compute_pin_base_size(&item, &prepared, image_dims);
        let (total_w, total_h) = pin_window_total_size(base_w, base_h);

        let sticker_id = self.pin_sticker_seq;
        self.pin_sticker_seq = self.pin_sticker_seq.wrapping_add(1);
        let (dx, dy) = next_cascade_offset(sticker_id);

        let base_bounds = WindowBounds::centered(size(total_w, total_h), cx);
        let cascaded_bounds = match base_bounds {
            WindowBounds::Windowed(b) => WindowBounds::Windowed(Bounds::new(
                point(b.origin.x + px(dx), b.origin.y + px(dy)),
                b.size,
            )),
            other => other,
        };

        let options = WindowOptions {
            window_bounds: Some(cascaded_bounds),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let payload = PinStickerPayload {
            sticker_id,
            item: Rc::new(item),
            prepared: Rc::new(prepared),
            image,
            base_w,
            base_h,
        };

        let runtime = Rc::clone(&self.runtime);
        let close_tx = self.pin_close_tx.clone();
        let wake = Rc::clone(&self.wake_drain);
        let mut built_view: Option<Entity<PinStickerView>> = None;

        let opened = cx.open_window(options, |window, cx| {
            let on_close = Rc::new(move |sid: u64, _cx: &mut App| {
                let _ = close_tx.send(sid);
                wake();
            });
            let view = cx.new(|cx| PinStickerView::new(runtime, payload, on_close, window, cx));
            built_view = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        match (opened, built_view) {
            (Ok(handle), Some(view)) => {
                self.pin_stickers.push((sticker_id, handle.into(), view));
                if self.runtime.snapshot_config().pin_hide_panel_after_pin {
                    self.handle_after_paste(cx);
                }
            }
            (Err(err), _) => {
                tracing::warn!(error = %err, "failed to open pinned desktop sticker window");
            }
            (Ok(_), None) => {}
        }
    }

    fn sync_pin_stickers_theme(&mut self, cx: &mut App) {
        self.pin_stickers.retain(|(_, handle, view)| {
            let view = view.clone();
            handle
                .update(cx, |_, window, cx| {
                    view.update(cx, |v, cx| v.sync_theme(window, cx));
                })
                .is_ok()
        });
    }

    fn close_all_pin_stickers(&mut self, cx: &mut App) {
        for (_, handle, _) in self.pin_stickers.drain(..) {
            let _ = handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        }
    }

    fn ensure_window(&mut self, settings_target: Option<Option<SettingsTab>>, cx: &mut App) {
        let open_settings_immediately = settings_target.is_some();
        let target_tab = settings_target.flatten();
        self.quiet_idle_since = None;
        self.idle_reclaimed = false;
        self.close_hover_preview(cx);
        self.close_tray_menu(cx);
        self.suppress_blur_until = Some(Instant::now() + Duration::from_millis(380));
        self.blur_started_at = None;

        let cfg = self.runtime.snapshot_config();

        if let Some((handle, view)) = &self.active_window {
            let view = view.clone();
            let mut is_pinned = false;
            let mut was_capsule_standby = false;
            let res = handle.update(cx, |_, window, cx| {
                view.update(cx, |ws, cx| {
                    is_pinned = ws.is_window_pinned();
                    was_capsule_standby = ws.stage != FloatingStage::FullPanel;
                    if was_capsule_standby && open_settings_immediately {
                        ws.prepare_settings_for_capsule_expand(target_tab, window, cx);
                        ws.restore_full_panel(true, false, window, cx);
                    } else {
                        ws.restore_full_panel(true, false, window, cx);
                        if open_settings_immediately {
                            ws.open_settings(target_tab, window, cx);
                        } else if ws.history_snapshot_dirty && !was_capsule_standby {
                            ws.history_snapshot_dirty = false;
                            ws.history.update(cx, |h, cx| h.refresh_items(cx));
                        }
                    }
                });
                remember_own_window_hwnd();
                if !was_capsule_standby {
                    window.activate_window();
                    sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                }
            });
            if res.is_ok() {
                let keep_topmost = is_pinned || cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                if !was_capsule_standby {
                    bring_own_window_to_front(keep_topmost);
                } else {
                    set_own_window_topmost(keep_topmost);
                }
                #[cfg(target_os = "windows")]
                let focused_now = is_own_process_foreground();
                #[cfg(not(target_os = "windows"))]
                let focused_now = true;
                self.last_window_focused = focused_now;
                self.awaiting_initial_focus = !focused_now;
                self.panel_opened_at = Some(Instant::now());
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_shown();
                }
                return;
            }
            self.active_window = None;
        }

        self.runtime.remember_foreground_window();

        let visual_w = if open_settings_immediately || !cfg.is_compact_mode {
            cfg.scaled_dual_width()
        } else {
            cfg.scaled_slim_width()
        };
        let visual_h = cfg.scaled_window_height();
        let pad = WINDOW_SHADOW_MARGIN * 2.0;

        let bounds = WindowBounds::centered(size(px(visual_w + pad), px(visual_h + pad)), cx);
        let options = WindowOptions {
            window_bounds: Some(bounds),
            titlebar: None,
            focus: true,
            show: true,
            kind: WindowKind::PopUp,
            is_movable: true,
            is_resizable: true,
            is_minimizable: false,
            // Disable GPUI's default 30fps inactive-window throttle so hover-expanding from the
            // unfocused mini-capsule animates at the exact same native refresh rate as `Alt+V`.
            inactive_frame_interval: None,
            window_min_size: Some(size(
                px(CAPSULE_IDLE_WIDTH + pad),
                px(CAPSULE_IDLE_HEIGHT + pad),
            )),
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };

        let runtime = Rc::clone(&self.runtime);
        let tx = self.action_tx.clone();
        let wake_actions = Rc::clone(&self.wake_drain);
        let mut built_view: Option<Entity<AppWorkspaceView>> = None;
        let opened = cx.open_window(options, |window, cx| {
            remember_own_window_hwnd();
            sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
            let rt = Rc::clone(&runtime);
            let act_tx = tx.clone();
            let wake = Rc::clone(&wake_actions);
            let view = cx.new(|cx| {
                let mut ws = AppWorkspaceView::new(
                    rt,
                    Rc::new(move |act| {
                        let _ = act_tx.send(act);
                        wake();
                    }),
                    window,
                    cx,
                );
                if open_settings_immediately {
                    ws.open_settings(target_tab, window, cx);
                }
                ws
            });
            built_view = Some(view.clone());
            cx.new(|cx| {
                gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
            })
        });

        match (opened, built_view) {
            (Ok(handle), Some(view)) => {
                let any_handle: AnyWindowHandle = handle.into();
                remember_own_window_hwnd();
                let mut scale = 1.0_f32;
                let _ = any_handle.update(cx, |_, window, _| {
                    scale = window.scale_factor().max(0.5);
                    sync_native_shadow_region(window, LayoutSpec::WINDOW_RADIUS);
                });
                let phys_w = (visual_w * scale).round() as i32;
                let phys_h = (visual_h * scale).round() as i32;
                let phys_margin = (DOCK_MARGIN_LOGICAL * scale).round() as i32;
                let keep_topmost = cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                if let Some((px_x, px_y)) = compute_popup_visual_origin(PopupPositionInput {
                    mode: cfg.popup_position,
                    phys_w,
                    phys_h,
                    margin: phys_margin,
                    cursor_pos: cursor_screen_pos(),
                    cursor_work_area: cursor_monitor_work_area(),
                    remembered_origin: cfg.remembered_window_origin,
                    fallback_work_area: own_window_monitor_work_area(),
                }) {
                    apply_own_window_visual_bounds(px_x, px_y, phys_w, phys_h, Some(keep_topmost));
                }
                bring_own_window_to_front(keep_topmost);
                #[cfg(target_os = "windows")]
                let focused_now = is_own_process_foreground();
                #[cfg(not(target_os = "windows"))]
                let focused_now = true;
                self.active_window = Some((any_handle, view));
                self.last_window_focused = focused_now;
                self.awaiting_initial_focus = !focused_now;
                self.panel_opened_at = Some(Instant::now());
                if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
                    sm.mark_shown();
                }
            }
            (Err(err), _) => {
                tracing::error!(error = %err, "failed to open ClipboardX floating panel");
            }
            (Ok(_), None) => {
                tracing::error!("floating panel opened without constructing workspace view");
            }
        }
    }

    fn show_panel(&mut self, cx: &mut App) {
        self.ensure_window(None, cx);
    }

    fn show_settings_inline(&mut self, cx: &mut App) {
        self.ensure_window(Some(None), cx);
    }

    fn show_settings_tab_inline(&mut self, tab: SettingsTab, cx: &mut App) {
        self.ensure_window(Some(Some(tab)), cx);
    }

    fn hide_panel(&mut self, cx: &mut App) {
        self.destroy_hover_preview(cx);
        if let Some((handle, _)) = self.active_window.take() {
            let _ = handle.update(cx, |_, window, _cx| {
                window.remove_window();
            });
        }
        self.last_window_focused = false;
        self.awaiting_initial_focus = false;
        self.panel_opened_at = None;
        self.blur_started_at = None;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }
        self.quiet_idle_since = None;
        self.idle_reclaimed = false;
    }

    fn enter_standby_for_config(&mut self, cx: &mut App) {
        self.destroy_hover_preview(cx);
        self.last_window_focused = false;
        self.awaiting_initial_focus = false;
        self.panel_opened_at = None;
        self.blur_started_at = None;
        if let Ok(mut sm) = self.runtime.trigger_sm.lock() {
            sm.mark_hidden();
        }
        let cfg = self.runtime.snapshot_config();
        match cfg.blur_behavior {
            WindowBlurBehavior::DockRightCapsule => {
                if let Some((handle, view)) = &self.active_window {
                    let view = view.clone();
                    let _ = handle.update(cx, |_, window, cx| {
                        view.update(cx, |ws, cx| ws.enter_mini_capsule_idle(window, cx));
                    });
                }
                self.quiet_idle_since = None;
                self.idle_reclaimed = false;
            }
            WindowBlurBehavior::AutoHide => {
                self.hide_panel(cx);
            }
        }
    }

    /// Reclaims transient preview caches, decoded thumbnail textures, SQLite page buffers,
    /// and idle OS working-set pages once the window settles into capsule or tray standby.
    fn perform_idle_memory_reclaim(&mut self, cx: &mut App) {
        let can_reclaim = match &self.active_window {
            None => true,
            Some((_, view)) => view.read(cx).is_quiet_capsule_idle(),
        };
        if !can_reclaim {
            return;
        }
        self.destroy_hover_preview(cx);

        let mut images = self.runtime.drain_image_cache();
        if let Some((handle, view)) = &self.active_window {
            let view = view.clone();
            let _ = handle.update(cx, |_, _, cx| {
                if let Some(extra) = view.update(cx, |ws, cx| ws.reclaim_idle_caches(cx)) {
                    images.push(extra);
                }
            });
        }
        drop(images);

        self.runtime.reclaim_storage_memory();
        trim_process_working_set();
    }

    fn handle_after_paste(&mut self, cx: &mut App) {
        self.close_hover_preview(cx);
        let is_pinned = self
            .active_window
            .as_ref()
            .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
        if is_pinned {
            return;
        }
        let cfg = self.runtime.snapshot_config();
        if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
            self.hide_panel(cx);
            return;
        }
        self.suppress_focus_expand_until = Some(Instant::now() + Duration::from_millis(420));
        self.last_window_focused = false;
        self.blur_started_at = None;
        self.enter_standby_for_config(cx);
    }

    fn handle_tray_action(&mut self, action: TrayAction, cx: &mut App) {
        match action {
            TrayAction::ShowOrHide => {
                self.close_tray_menu(cx);
                let is_full_visible_and_active =
                    (self.last_window_focused || self.awaiting_initial_focus)
                        && self.active_window.as_ref().is_some_and(|(_, view)| {
                            view.read(cx).stage == FloatingStage::FullPanel
                        });
                if is_full_visible_and_active {
                    let blur_mode = self.runtime.snapshot_config().blur_behavior;
                    if blur_mode == WindowBlurBehavior::AutoHide {
                        self.hide_panel(cx);
                    } else {
                        self.last_window_focused = false;
                        self.blur_started_at = None;
                        self.suppress_focus_expand_until =
                            Some(Instant::now() + Duration::from_millis(360));
                        self.enter_standby_for_config(cx);
                    }
                } else {
                    self.show_panel(cx);
                }
            }
            TrayAction::OpenMenu { x, y } => {
                self.open_tray_menu(x, y, cx);
            }
            TrayAction::TogglePause => {
                self.close_tray_menu(cx);
                let _ = self.runtime.toggle_pause();
                self.runtime.notify_ui(UiEvent::HistoryUpdated);
            }
            TrayAction::OpenSettings => {
                self.show_settings_inline(cx);
            }
            TrayAction::Quit => {
                self.close_all_pin_stickers(cx);
                self.destroy_hover_preview(cx);
                self.close_tray_menu(cx);
                cx.quit();
            }
        }
    }

    fn poll_tray_menu_focus(&mut self, cx: &mut App) {
        let Some((handle, opened_at)) = self.tray_menu_window else {
            return;
        };
        if opened_at.elapsed() < Duration::from_millis(220) {
            return;
        }
        let mut still_active = false;
        let ok = handle
            .update(cx, |_, window, _| {
                still_active = window.is_window_active();
            })
            .is_ok();
        if !ok {
            self.tray_menu_window = None;
        } else if !still_active {
            self.close_tray_menu(cx);
        }
    }

    fn poll_focus_and_docking(&mut self, cx: &mut App) {
        if self.tray_menu_window.is_some() {
            return;
        }
        if is_blind_dragging() {
            if !is_left_mouse_button_down()
                && let Some((handle, view)) = self.active_window.as_ref().cloned()
            {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.finish_blind_drag(window);
                        cx.notify();
                    });
                });
            } else {
                return;
            }
        }

        #[cfg(target_os = "windows")]
        let os_fg = is_own_process_foreground();
        #[cfg(not(target_os = "windows"))]
        let os_fg = false;

        if !os_fg {
            self.runtime.remember_foreground_window();
        }

        let Some((handle, view)) = self.active_window.as_ref().cloned() else {
            return;
        };

        let now = Instant::now();
        let cfg = self.runtime.snapshot_config();

        let (
            ws_stage,
            ws_pointer_over,
            ws_hover_entered,
            ws_hover_left,
            ws_hover_expanded,
            on_settings,
            window_pinned,
            editing_form,
        ) = {
            let ws = view.read(cx);
            (
                ws.stage,
                ws.is_pointer_over,
                ws.hover_entered_at,
                ws.hover_left_at,
                ws.hover_expanded_panel,
                ws.is_on_settings(),
                ws.is_window_pinned(),
                ws.is_editing_inline_form(cx),
            )
        };

        let in_capsule = ws_stage == FloatingStage::MiniCapsuleIdle;
        let over_preview = self.is_pointer_over_hover_preview(cx);
        let cursor_over_opt =
            is_cursor_over_own_window().map(|over_main| over_main || over_preview);
        let hover_state_changed = cursor_over_opt.is_some_and(|over| over != ws_pointer_over);
        let capsule_timer_pending = (in_capsule && ws_pointer_over && ws_hover_entered.is_some())
            || (ws_stage == FloatingStage::FullPanel
                && ws_hover_expanded
                && !window_pinned
                && !ws_pointer_over
                && ws_hover_left.is_some());

        let mut left_window = false;
        #[cfg(target_os = "windows")]
        let now_focused = {
            if os_fg {
                remember_own_window_hwnd();
            }
            if hover_state_changed || capsule_timer_pending {
                let ok = handle
                    .update(cx, |_, window, cx| {
                        view.update(cx, |ws, cx| {
                            left_window = ws.tick_capsule_hover(now, cursor_over_opt, window, cx);
                        });
                    })
                    .is_ok();
                if !ok {
                    self.active_window = None;
                    self.close_hover_preview(cx);
                    return;
                }
            }
            os_fg
        };

        #[cfg(not(target_os = "windows"))]
        let now_focused = {
            let mut active = false;
            let ok = handle
                .update(cx, |_, window, cx| {
                    active = window.is_window_active();
                    if hover_state_changed || capsule_timer_pending {
                        view.update(cx, |ws, cx| {
                            left_window = ws.tick_capsule_hover(now, cursor_over_opt, window, cx);
                        });
                    }
                })
                .is_ok();
            if !ok {
                self.active_window = None;
                self.close_hover_preview(cx);
                return;
            }
            active
        };

        if left_window && self.hover_preview_visible && !over_preview {
            self.hover_preview_keyboard_pinned = false;
            self.hover_preview_leave_at.get_or_insert(now);
        }

        if now_focused {
            self.blur_started_at = None;
            self.awaiting_initial_focus = false;
            if !self.last_window_focused {
                self.last_window_focused = true;
                let allow_expand = !in_capsule
                    && self
                        .suppress_focus_expand_until
                        .is_none_or(|until| now >= until);
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.restore_full_panel(allow_expand, false, window, cx);
                    });
                });
            }
        } else {
            if window_pinned || editing_form {
                self.blur_started_at = None;
                self.last_window_focused = false;
                return;
            }
            if self.suppress_blur_until.is_some_and(|until| now < until) {
                return;
            }
            if self.last_window_focused {
                let blur_since = *self.blur_started_at.get_or_insert(now);
                if now.duration_since(blur_since) < Duration::from_millis(120) {
                    return;
                }
                self.last_window_focused = false;
                self.awaiting_initial_focus = false;
                if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                    if !on_settings {
                        self.hide_panel(cx);
                    }
                } else if !in_capsule {
                    self.enter_standby_for_config(cx);
                }
            } else if self.awaiting_initial_focus && !in_capsule {
                // When launched or woken while an elevated terminal/IDE holds Windows foreground
                // lock, keep the panel visibly open instead of auto-collapsing after 500ms; only
                // dismiss if the user deliberately clicks outside the panel after a brief grace window.
                let grace_elapsed = self
                    .panel_opened_at
                    .is_none_or(|opened| now.duration_since(opened) >= Duration::from_millis(600));
                let clicked_outside =
                    cursor_over_opt == Some(false) && !over_preview && is_any_mouse_button_down();
                if grace_elapsed && clicked_outside {
                    self.awaiting_initial_focus = false;
                    self.panel_opened_at = None;
                    if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                        if !on_settings {
                            self.hide_panel(cx);
                        }
                    } else {
                        self.enter_standby_for_config(cx);
                    }
                }
            }
        }
    }

    fn drain_pending_actions(&mut self, cx: &mut App) {
        while let Ok(closed_sid) = self.pin_close_rx.try_recv() {
            self.pin_stickers.retain(|(sid, _, _)| *sid != closed_sid);
        }

        while let Ok(act) = self.tray_menu_rx.try_recv() {
            self.handle_tray_action(act, cx);
        }

        while let Ok(act) = self.action_rx.try_recv() {
            match act {
                ShellAction::Panel(PanelRequest::HideWindow) => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, _, cx| {
                            view.update(cx, |ws, cx| {
                                if ws.is_window_pinned() {
                                    ws.toggle_window_pin(cx);
                                }
                            });
                        });
                    }
                    let blur_mode = self.runtime.snapshot_config().blur_behavior;
                    if blur_mode == WindowBlurBehavior::DockRightCapsule {
                        let prev_token = self
                            .runtime
                            .last_foreground
                            .lock()
                            .ok()
                            .and_then(|guard| *guard);
                        if let Some(target) = prev_token {
                            let _ = self.runtime.platform.restore_foreground_window(target);
                        }
                        self.last_window_focused = false;
                        self.blur_started_at = None;
                        self.suppress_focus_expand_until =
                            Some(Instant::now() + Duration::from_millis(520));
                        self.enter_standby_for_config(cx);
                    } else {
                        self.hide_panel(cx);
                    }
                }
                ShellAction::Panel(PanelRequest::AfterPaste) => self.handle_after_paste(cx),
                ShellAction::Panel(PanelRequest::OpenSettings) => self.show_settings_inline(cx),
                ShellAction::Panel(PanelRequest::OpenSettingsAbout) => {
                    self.show_settings_tab_inline(SettingsTab::AboutUpdates, cx)
                }
                ShellAction::Panel(PanelRequest::ToggleCompact) => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| ws.toggle_compact_animated(window, cx));
                        });
                    }
                }
                ShellAction::Panel(PanelRequest::ToggleWindowPin) => {
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let mut pinned = false;
                        let _ = handle.update(cx, |_, _, cx| {
                            view.update(cx, |ws, cx| {
                                pinned = ws.toggle_window_pin(cx);
                            });
                        });
                        let cfg = self.runtime.snapshot_config();
                        set_own_window_topmost(
                            pinned || cfg.blur_behavior != WindowBlurBehavior::AutoHide,
                        );
                    }
                }
                ShellAction::Panel(PanelRequest::HoverPreview(req)) => {
                    self.request_hover_preview(req, cx);
                }
                ShellAction::Panel(PanelRequest::PinToScreen(item_id)) => {
                    self.open_pin_sticker(item_id, cx);
                }
                ShellAction::CapsuleExpandFull => {
                    self.close_hover_preview(cx);
                    self.show_panel(cx);
                }
            }
        }
    }

    fn tick(&mut self, cx: &mut App) {
        self.poll_tray_menu_focus(cx);
        self.drain_pending_actions(cx);
        self.poll_hover_preview_lifecycle(Instant::now(), cx);

        self.poll_focus_and_docking(cx);

        let cfg = self.runtime.snapshot_config();
        let (hk_event, toggle_outcome) = self.runtime.handle_hotkey_tick();

        if let Some(ev) = hk_event {
            match ev {
                HotkeyEventKind::TogglePanelPressed => match toggle_outcome {
                    TriggerOutcome::Show => {
                        self.show_panel(cx);
                        if is_hotkey_main_key_held(&cfg.toggle_hotkey)
                            && let Some((handle, view)) = self.active_window.as_ref().cloned()
                        {
                            let hk = cfg.toggle_hotkey.clone();
                            let _ = handle.update(cx, |_, window, cx| {
                                view.update(cx, |ws, cx| {
                                    ws.history.update(cx, |h, cx| {
                                        h.arm_hotkey_repeat_guard(&hk, window, cx);
                                    });
                                });
                            });
                        }
                    }
                    TriggerOutcome::Hide => {
                        if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                            self.hide_panel(cx);
                        } else {
                            self.last_window_focused = false;
                            self.blur_started_at = None;
                            self.suppress_focus_expand_until =
                                Some(Instant::now() + Duration::from_millis(360));
                            self.enter_standby_for_config(cx);
                        }
                    }
                    TriggerOutcome::None => {}
                },
                HotkeyEventKind::ToggleCompactPressed => {
                    self.close_hover_preview(cx);
                    if let Some((handle, view)) = &self.active_window {
                        let view = view.clone();
                        let _ = handle.update(cx, |_, window, cx| {
                            view.update(cx, |ws, cx| ws.toggle_compact_animated(window, cx));
                        });
                    }
                }
                HotkeyEventKind::TogglePausePressed => {
                    let _ = self.runtime.toggle_pause();
                    self.runtime.notify_ui(UiEvent::HistoryUpdated);
                }
            }
        }

        let needs_poll = self
            .runtime
            .trigger_sm
            .lock()
            .map(|sm| sm.needs_modifier_polling())
            .unwrap_or(false);
        if needs_poll {
            let held = is_hotkey_any_key_held(&cfg.toggle_hotkey);
            let outcome = self
                .runtime
                .trigger_sm
                .lock()
                .map(|mut sm| {
                    sm.on_modifier_tick(
                        cfg.hotkey_trigger_mode,
                        held,
                        cfg.hold_threshold_ms,
                        Instant::now(),
                    )
                })
                .unwrap_or(TriggerOutcome::None);
            if outcome == TriggerOutcome::Hide {
                if cfg.blur_behavior == WindowBlurBehavior::AutoHide {
                    self.hide_panel(cx);
                } else {
                    self.last_window_focused = false;
                    self.blur_started_at = None;
                    self.suppress_focus_expand_until =
                        Some(Instant::now() + Duration::from_millis(360));
                    self.enter_standby_for_config(cx);
                }
            }
        }

        // Release the hotkey search-input focus guard as soon as the physical trigger key lifts,
        // restoring seamless type-to-search without any leaked auto-repeat characters.
        if !is_hotkey_main_key_held(&cfg.toggle_hotkey)
            && let Some((handle, view)) = self.active_window.as_ref().cloned()
        {
            let armed = view.read(cx).history.read(cx).has_hotkey_repeat_guard();
            if armed {
                let _ = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.history.update(cx, |h, cx| {
                            h.release_hotkey_repeat_guard(window, cx);
                        });
                    });
                });
            }
        }

        if let Some(action) = self.runtime.poll_tray_action() {
            self.handle_tray_action(action, cx);
        }

        let updates = self.runtime.drain_ui_events();
        if !updates.is_empty() {
            if updates.contains(&UiEvent::ActivateExistingInstance) {
                self.show_panel(cx);
            }
            let config_changed = updates.contains(&UiEvent::ConfigUpdated);
            let history_changed = updates.contains(&UiEvent::HistoryUpdated);
            let update_changed = updates.contains(&UiEvent::UpdateStateChanged);
            if config_changed {
                let is_pinned = self
                    .active_window
                    .as_ref()
                    .is_some_and(|(_, view)| view.read(cx).is_window_pinned());
                let topmost = is_pinned || cfg.blur_behavior != WindowBlurBehavior::AutoHide;
                set_own_window_topmost(topmost);
                self.sync_pin_stickers_theme(cx);
                if let Some((handle, view)) = self.hover_preview_window.as_ref().cloned() {
                    let _ = handle.update(cx, |_, window, cx| {
                        view.update(cx, |v, cx| v.sync_config(window, cx));
                    });
                }
            }
            if let Some((handle, view)) = &self.active_window {
                let view = view.clone();
                let res = handle.update(cx, |_, window, cx| {
                    view.update(cx, |ws, cx| {
                        ws.refresh_events(
                            history_changed,
                            config_changed,
                            update_changed,
                            window,
                            cx,
                        )
                    });
                });
                if res.is_err() {
                    self.active_window = None;
                }
            }
            if history_changed {
                self.quiet_idle_since = None;
                self.idle_reclaimed = false;
                if self.hover_preview_visible
                    && let Some(req) = self.hover_preview_last_req
                {
                    self.show_hover_preview_now(req, cx);
                }
            }
        }

        let now = Instant::now();
        if let Some(trim_due) = self.startup_trim_at
            && now >= trim_due
        {
            self.startup_trim_at = None;
            self.runtime.reclaim_storage_memory();
            trim_process_working_set();
        }

        // Unified state-machine idle memory reclamation: catches EVERY return to quiet capsule
        // or tray standby (blur, hover-collapse, Esc, after-paste, or background copy pulse).
        if self.is_quiet_standby(cx) {
            if !self.idle_reclaimed {
                let since = *self.quiet_idle_since.get_or_insert(now);
                if now.duration_since(since) >= Duration::from_millis(600) {
                    self.idle_reclaimed = true;
                    self.perform_idle_memory_reclaim(cx);
                }
            }
        } else {
            self.quiet_idle_since = None;
            self.idle_reclaimed = false;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HoverBridgeAction {
    KeepOpen,
    ArmGraceTimer(Instant),
    CloseNow,
}

/// Evaluates the 140ms cross-gap bridge state machine between the slim list and the external
/// hover preview card so moving across the `8px` gap keeps the popup alive, while leaving both
/// windows dismisses it cleanly.
fn next_hover_bridge_action(
    leave_at: Option<Instant>,
    keyboard_pinned: bool,
    over_preview: bool,
    over_main_window: bool,
    now: Instant,
) -> HoverBridgeAction {
    if over_preview || keyboard_pinned {
        return HoverBridgeAction::KeepOpen;
    }
    if let Some(left) = leave_at {
        if now.saturating_duration_since(left) >= Duration::from_millis(HOVER_BRIDGE_GRACE_MS) {
            HoverBridgeAction::CloseNow
        } else {
            HoverBridgeAction::KeepOpen
        }
    } else if !over_main_window {
        HoverBridgeAction::ArmGraceTimer(now)
    } else {
        HoverBridgeAction::KeepOpen
    }
}

/// Computes logical popup bounds beside the main window on non-Windows platforms.
fn compute_logical_popup_bounds(
    main_bounds: Bounds<gpui_kit::Pixels>,
    row_visual_center_y: f32,
    card_w: f32,
    total_w: f32,
    total_h: f32,
) -> (Bounds<gpui_kit::Pixels>, bool) {
    let main_vis_x = f32::from(main_bounds.origin.x) + WINDOW_SHADOW_MARGIN;
    let main_vis_y = f32::from(main_bounds.origin.y) + WINDOW_SHADOW_MARGIN;
    let main_vis_r =
        f32::from(main_bounds.origin.x + main_bounds.size.width) - WINDOW_SHADOW_MARGIN;
    let fits_left = main_vis_x - HOVER_CARD_GAP - card_w >= 4.0;
    let (vis_x, on_left) = if fits_left {
        (main_vis_x - HOVER_CARD_GAP - HOVER_POPUP_CANVAS_WIDTH, true)
    } else {
        (main_vis_r + HOVER_CARD_GAP, false)
    };
    let anchor_y = main_vis_y + row_visual_center_y;
    let vis_y = (anchor_y - HOVER_POPUP_CANVAS_HEIGHT * 0.5).max(4.0);
    (
        Bounds::new(
            point(
                px(vis_x - WINDOW_SHADOW_MARGIN),
                px(vis_y - WINDOW_SHADOW_MARGIN),
            ),
            size(px(total_w), px(total_h)),
        ),
        on_left,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_bridge_keeps_popup_alive_across_gap_and_closes_after_grace() {
        let t0 = Instant::now();
        // Pointer leaves row: grace timer armed at t0 -> stays open at +80ms across the 8px gap
        assert_eq!(
            next_hover_bridge_action(
                Some(t0),
                false,
                false,
                false,
                t0 + Duration::from_millis(80)
            ),
            HoverBridgeAction::KeepOpen
        );
        // Pointer enters preview card -> stays open indefinitely
        assert_eq!(
            next_hover_bridge_action(
                Some(t0),
                false,
                true,
                false,
                t0 + Duration::from_millis(500)
            ),
            HoverBridgeAction::KeepOpen
        );
        // Grace timer expires without entering preview card -> closes
        assert_eq!(
            next_hover_bridge_action(
                Some(t0),
                false,
                false,
                false,
                t0 + Duration::from_millis(HOVER_BRIDGE_GRACE_MS + 5)
            ),
            HoverBridgeAction::CloseNow
        );
        // Keyboard-pinned preview stays open even when mouse rests outside both windows
        assert_eq!(
            next_hover_bridge_action(None, true, false, false, t0 + Duration::from_secs(5)),
            HoverBridgeAction::KeepOpen
        );
        // Leaving preview directly into desktop arms the grace timer
        let t_leave = t0 + Duration::from_secs(2);
        assert_eq!(
            next_hover_bridge_action(None, false, false, false, t_leave),
            HoverBridgeAction::ArmGraceTimer(t_leave)
        );
    }

    #[test]
    fn shell_morph_interpolates_offsets_dimensions_and_radius_smoothly() {
        let start = Instant::now();
        let morph = ShellMorphAnim {
            from_x: 145.0,
            from_y: 181.0,
            from_w: CAPSULE_IDLE_WIDTH,
            from_h: CAPSULE_IDLE_HEIGHT,
            from_r: CAPSULE_IDLE_RADIUS,
            to_x: 0.0,
            to_y: 0.0,
            to_w: LayoutSpec::WINDOW_SLIM_WIDTH,
            to_h: LayoutSpec::WINDOW_HEIGHT,
            to_r: LayoutSpec::WINDOW_RADIUS,
            inner_w: LayoutSpec::WINDOW_SLIM_WIDTH,
            inner_h: LayoutSpec::WINDOW_HEIGHT,
            fade_content: true,
            glide_window: None,
            completion: MorphCompletion::None,
            started_at: start,
            duration_ms: MotionSpec::FULL_EXPAND_MS,
        };

        let (x0, y0, w0, h0, r0, p0, done0) = morph.sample(start);
        assert_eq!(
            (x0, y0, w0, h0, r0, p0, done0),
            (145.0, 181.0, 38.0, 58.0, 19.0, 0.0, false)
        );

        let (xm, ym, wm, hm, rm, pm, donem) = morph.sample(start + Duration::from_millis(90));
        assert!(xm > 0.0 && xm < 145.0);
        assert!(ym > 0.0 && ym < 181.0);
        assert!(wm > CAPSULE_IDLE_WIDTH && wm < LayoutSpec::WINDOW_SLIM_WIDTH);
        assert!(hm > CAPSULE_IDLE_HEIGHT && hm < LayoutSpec::WINDOW_HEIGHT);
        assert!(rm < CAPSULE_IDLE_RADIUS && rm > LayoutSpec::WINDOW_RADIUS);
        assert!(pm > 0.85 && pm < 1.0);
        assert!(!donem);

        let (x1, y1, w1, h1, r1, p1, done1) = morph.sample(start + Duration::from_millis(240));
        assert_eq!(
            (x1, y1, w1, h1, r1, p1, done1),
            (
                0.0,
                0.0,
                LayoutSpec::WINDOW_SLIM_WIDTH,
                LayoutSpec::WINDOW_HEIGHT,
                LayoutSpec::WINDOW_RADIUS,
                1.0,
                true
            )
        );
    }

    #[test]
    fn free_mid_screen_capsule_expand_and_collapse_preserve_exact_pixel_continuity() {
        let work = (0, 0, 1920, 1040);
        // Free capsule parked near top-right (62px from right edge, outside snap threshold)
        let cap_rect = (1820, 60, 1858, 118);
        let placement = CapsulePlacement::Free {
            vis_x: 1820,
            vis_y: 60,
        };
        let (px_x, px_y, offset) =
            compute_panel_bounds_from_capsule(cap_rect, work, placement, None, 680, 420, 12);
        // Dual panel is clamped inside work area at (1228, 12), completely enclosing (1820..1858, 60..118)
        assert_eq!((px_x, px_y), (1228, 12));
        assert_eq!(offset, Some((592, 48)));
        // Initial expand frame renders at px_x + 592 == 1820, px_y + 48 == 60 (0px jump)
        assert_eq!(px_x + 592, cap_rect.0);
        assert_eq!(px_y + 48, cap_rect.1);

        // Collapsing back from (1228, 12, 1908, 432) converges purely in-place with no window glide
        let plan = compute_capsule_collapse_plan(
            (1228, 12, 1908, 432),
            work,
            placement,
            (38, 58, 10, 16),
            1.0,
        );
        assert_eq!((plan.cap_x, plan.cap_y), (1820, 60));
        assert_eq!((plan.to_local_x, plan.to_local_y), (592.0, 48.0));
        assert!(plan.glide_window.is_none());
    }

    #[test]
    fn distant_panel_glides_smoothly_into_docked_capsule_with_zero_end_jump() {
        let work = (0, 0, 1920, 1040);
        let centered_panel = (796, 310, 1124, 730);
        let placement = CapsulePlacement::Docked {
            right: true,
            center_y: None,
        };
        let plan =
            compute_capsule_collapse_plan(centered_panel, work, placement, (38, 58, 10, 16), 1.0);
        assert_eq!(plan.cap_x, 1920 - 38 - 10);
        assert!(plan.glide_window.is_some());
        if let Some(((sx, sy), (ex, ey))) = plan.glide_window {
            assert_eq!((sx, sy), (796, 310));
            // At p = 1.0, glided window origin + local shell offset matches exact capsule coordinates
            assert_eq!(ex + plan.to_local_x.round() as i32, plan.cap_x);
            assert_eq!(ey + plan.to_local_y.round() as i32, plan.cap_y);
        }
    }

    #[test]
    fn popup_position_supports_auto_edge_follow_cursor_and_remember_last() {
        let work = Some((0, 0, 1920, 1040));
        // AutoEdge docks cleanly against right edge, vertically centered.
        let edge = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::AutoEdge,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((400, 300)),
            cursor_work_area: work,
            remembered_origin: None,
            fallback_work_area: work,
        });
        assert_eq!(edge, Some((1920 - 680 - 12, (1040 - 420) / 2)));

        // FollowCursor tracks cursor and clamps cleanly when near bottom-right corner.
        let cur_mid = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCursor,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((300, 200)),
            cursor_work_area: work,
            remembered_origin: None,
            fallback_work_area: work,
        });
        assert_eq!(cur_mid, Some((318, 218)));
        let cur_corner = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::FollowCursor,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((1890, 1020)),
            cursor_work_area: work,
            remembered_origin: None,
            fallback_work_area: work,
        });
        assert_eq!(cur_corner, Some((1920 - 680 - 12, 1040 - 420 - 12)));

        // RememberLast restores previously dragged position safely.
        let remembered = compute_popup_visual_origin(PopupPositionInput {
            mode: WindowPopupPosition::RememberLast,
            phys_w: 680,
            phys_h: 420,
            margin: 12,
            cursor_pos: Some((100, 100)),
            cursor_work_area: work,
            remembered_origin: Some((520, 260)),
            fallback_work_area: work,
        });
        assert_eq!(remembered, Some((520, 260)));
    }

    #[test]
    fn partially_clamped_slim_to_dual_collapse_restores_exact_pre_expand_origin() {
        let work = Some((0, 0, 1920, 1040));
        // Slim panel at x=1400 expanded to Dual 680 -> clamped to sx=1228 (shifted left by 172px)
        let (tx, ty, lx, ly) = compute_slim_collapse_target(
            (1228, 280),
            Some((1228, 280)),
            Some((1400, 280)),
            work,
            (680, 328, 420, 12),
            1.0,
        );
        assert_eq!((tx, ty), (1400, 280));
        assert_eq!((lx, ly), (172.0, 0.0));
    }
}
