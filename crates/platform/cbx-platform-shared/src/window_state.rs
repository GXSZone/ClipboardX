//! Process-wide mutually exclusive native window handle registry, shared DPI-aware chrome
//! metrics, borderless resize handle layout math, and custom-shadow visual inset helpers.

use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cbx_domain::{
    RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL, RoundedBox, ScreenRect, WindowRole, logical_x100_to_phys,
    phys_to_logical_x100,
};

struct RoleState {
    main: usize,
    hover_preview: usize,
    tray_menu: usize,
    context_popup: usize,
    color_loupe: usize,
    freeze_curtain: usize,
    pin_stickers: Vec<usize>,
}

impl RoleState {
    const fn new() -> Self {
        Self {
            main: 0,
            hover_preview: 0,
            tray_menu: 0,
            context_popup: 0,
            color_loupe: 0,
            freeze_curtain: 0,
            pin_stickers: Vec::new(),
        }
    }

    fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        if self.main == raw {
            Some(WindowRole::Main)
        } else if self.hover_preview == raw {
            Some(WindowRole::HoverPreview)
        } else if self.tray_menu == raw {
            Some(WindowRole::TrayMenu)
        } else if self.context_popup == raw {
            Some(WindowRole::ContextPopup)
        } else if self.color_loupe == raw {
            Some(WindowRole::ColorLoupe)
        } else if self.freeze_curtain == raw {
            Some(WindowRole::FreezeCurtain)
        } else if self.pin_stickers.contains(&raw) {
            Some(WindowRole::PinSticker)
        } else {
            None
        }
    }

    fn clear_from_all_roles(&mut self, raw: usize) {
        if self.main == raw {
            self.main = 0;
        }
        if self.hover_preview == raw {
            self.hover_preview = 0;
        }
        if self.tray_menu == raw {
            self.tray_menu = 0;
        }
        if self.context_popup == raw {
            self.context_popup = 0;
        }
        if self.color_loupe == raw {
            self.color_loupe = 0;
        }
        if self.freeze_curtain == raw {
            self.freeze_curtain = 0;
        }
        self.pin_stickers.retain(|&h| h != raw);
    }

    const fn active_transient_popup(&self) -> usize {
        if self.color_loupe != 0 {
            self.color_loupe
        } else if self.context_popup != 0 {
            self.context_popup
        } else {
            self.tray_menu
        }
    }
}

/// Inserts a pin-sticker handle into `list` after pruning dead handles according to `is_live`
/// and deduplicating existing entries.
pub fn register_pin_sticker_in<F>(list: &mut Vec<usize>, raw: usize, mut is_live: F)
where
    F: FnMut(usize) -> bool,
{
    list.retain(|&h| h != 0 && is_live(h));
    if raw != 0 && !list.contains(&raw) {
        list.push(raw);
    }
}

/// Thread-safe mutually exclusive window handle registry shared across Windows, macOS, and Linux.
///
/// Mirrors `WindowRole::Main` into an `AtomicUsize` so real-time OS keyboard hooks
/// (`WH_KEYBOARD_LL`) inspect the bound main window handle in O(1) without acquiring a `Mutex`.
pub struct WindowRoleRegistry {
    main_atomic: AtomicUsize,
    state: Mutex<RoleState>,
}

impl Default for WindowRoleRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowRoleRegistry {
    pub const fn new() -> Self {
        Self {
            main_atomic: AtomicUsize::new(0),
            state: Mutex::new(RoleState::new()),
        }
    }

    /// Lock-free O(1) read of the currently bound `WindowRole::Main` token, safe inside real-time
    /// OS input hook callbacks without priority inversion.
    pub fn main_handle_lock_free(&self) -> usize {
        self.main_atomic.load(Ordering::Acquire)
    }

    pub fn register(&self, role: WindowRole, raw: usize) {
        self.register_with_liveness(role, raw, |_| true);
    }

    pub fn register_with_liveness<F>(&self, role: WindowRole, raw: usize, is_live: F)
    where
        F: FnMut(usize) -> bool,
    {
        if raw == 0 {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.clear_from_all_roles(raw);
            match role {
                WindowRole::Main => state.main = raw,
                WindowRole::HoverPreview => state.hover_preview = raw,
                WindowRole::TrayMenu => {
                    state.context_popup = 0;
                    state.color_loupe = 0;
                    state.tray_menu = raw;
                }
                WindowRole::ContextPopup => {
                    state.tray_menu = 0;
                    state.color_loupe = 0;
                    state.context_popup = raw;
                }
                WindowRole::ColorLoupe => {
                    state.tray_menu = 0;
                    state.context_popup = 0;
                    state.color_loupe = raw;
                }
                WindowRole::FreezeCurtain => state.freeze_curtain = raw,
                WindowRole::PinSticker => {
                    register_pin_sticker_in(&mut state.pin_stickers, raw, is_live);
                }
            }
            self.main_atomic.store(state.main, Ordering::Release);
        }
    }

    pub fn unregister(&self, role: WindowRole) {
        let _ = self.unbind_role(role, None);
    }

    /// Conditionally unbinds `role` only when `expected` is `None` or matches the currently
    /// registered token, preventing delayed asynchronous teardown of an older window from clearing
    /// a newly created successor window.
    pub fn unbind_role(&self, role: WindowRole, expected: Option<usize>) -> bool {
        if let Some(0) = expected {
            return false;
        }
        let Ok(mut state) = self.state.lock() else {
            return false;
        };
        let removed = match role {
            WindowRole::Main => {
                if expected.is_none_or(|exp| state.main == exp) && state.main != 0 {
                    state.main = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::HoverPreview => {
                if expected.is_none_or(|exp| state.hover_preview == exp) && state.hover_preview != 0
                {
                    state.hover_preview = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::TrayMenu => {
                if expected.is_none_or(|exp| state.tray_menu == exp) && state.tray_menu != 0 {
                    state.tray_menu = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::ContextPopup => {
                if expected.is_none_or(|exp| state.context_popup == exp) && state.context_popup != 0
                {
                    state.context_popup = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::ColorLoupe => {
                if expected.is_none_or(|exp| state.color_loupe == exp) && state.color_loupe != 0 {
                    state.color_loupe = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::FreezeCurtain => {
                if expected.is_none_or(|exp| state.freeze_curtain == exp)
                    && state.freeze_curtain != 0
                {
                    state.freeze_curtain = 0;
                    true
                } else {
                    false
                }
            }
            WindowRole::PinSticker => match expected {
                Some(exp) => {
                    let before = state.pin_stickers.len();
                    state.pin_stickers.retain(|&h| h != exp);
                    state.pin_stickers.len() != before
                }
                None => {
                    let had = !state.pin_stickers.is_empty();
                    state.pin_stickers.clear();
                    had
                }
            },
        };
        self.main_atomic.store(state.main, Ordering::Release);
        removed
    }

    pub fn unregister_handle(&self, raw: usize) {
        if raw == 0 {
            return;
        }
        if let Ok(mut state) = self.state.lock() {
            state.clear_from_all_roles(raw);
            self.main_atomic.store(state.main, Ordering::Release);
        }
    }

    pub fn get(&self, role: WindowRole) -> usize {
        if role == WindowRole::Main {
            return self.main_handle_lock_free();
        }
        self.state
            .lock()
            .map(|state| match role {
                WindowRole::Main => state.main,
                WindowRole::HoverPreview => state.hover_preview,
                WindowRole::TrayMenu => state.tray_menu,
                WindowRole::ContextPopup => state.context_popup,
                WindowRole::ColorLoupe => state.color_loupe,
                WindowRole::FreezeCurtain => state.freeze_curtain,
                WindowRole::PinSticker => state.pin_stickers.last().copied().unwrap_or(0),
            })
            .unwrap_or(0)
    }

    /// Returns the currently bound transient popup handle across `ColorLoupe`, `ContextPopup`,
    /// and `TrayMenu` (0 when no transient popup is active).
    pub fn active_transient_popup(&self) -> usize {
        self.state
            .lock()
            .map(|state| state.active_transient_popup())
            .unwrap_or(0)
    }

    pub fn pin_stickers(&self) -> Vec<usize> {
        self.state
            .lock()
            .map(|state| state.pin_stickers.clone())
            .unwrap_or_default()
    }

    /// Returns all currently registered non-zero handles across every role (main panel,
    /// hover preview, tray/context/loupe popup, freeze curtain, and every pin sticker),
    /// deduplicated in deterministic role order.
    pub fn all_registered_handles(&self) -> Vec<usize> {
        let Ok(state) = self.state.lock() else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(6 + state.pin_stickers.len());
        for h in [
            state.main,
            state.hover_preview,
            state.tray_menu,
            state.context_popup,
            state.color_loupe,
            state.freeze_curtain,
        ]
        .into_iter()
        .chain(state.pin_stickers.iter().copied())
        {
            if h != 0 && !out.contains(&h) {
                out.push(h);
            }
        }
        out
    }

    pub fn prune_pin_stickers<F>(&self, mut is_live: F)
    where
        F: FnMut(usize) -> bool,
    {
        if let Ok(mut state) = self.state.lock() {
            state.pin_stickers.retain(|&h| h != 0 && is_live(h));
        }
    }

    pub fn role_of(&self, raw: usize) -> Option<WindowRole> {
        if raw == 0 {
            return None;
        }
        self.state.lock().ok().and_then(|state| state.role_of(raw))
    }

    pub fn is_reserved_for_other_role(&self, raw: usize, target_role: WindowRole) -> bool {
        raw != 0
            && self
                .role_of(raw)
                .is_some_and(|existing| existing != target_role)
    }
}

/// Computes the outer native minimum track size `(outer_min_w, outer_min_h)` in physical pixels
/// from the stage's minimum inner visual dimensions, single-side custom shadow margin, and any
/// OS non-client frame delta.
pub fn compute_min_track_outer_size(
    min_visual_phys: (i32, i32),
    shadow_margin_phys: i32,
    non_client_delta: (i32, i32),
) -> (i32, i32) {
    let pad = shadow_margin_phys.max(0).saturating_mul(2);
    let min_w = min_visual_phys
        .0
        .max(24)
        .saturating_add(pad)
        .saturating_add(non_client_delta.0.max(0));
    let min_h = min_visual_phys
        .1
        .max(24)
        .saturating_add(pad)
        .saturating_add(non_client_delta.1.max(0));
    (min_w, min_h)
}

/// Insets an outer OS window rectangle `(l, t, r, b)` by `shadow_margin_phys` on all four sides to
/// yield the inner visible card rectangle.
pub fn inset_visual_rect_by_shadow_margin(
    outer_rect: ScreenRect,
    shadow_margin_phys: i32,
) -> ScreenRect {
    let m = shadow_margin_phys.max(0);
    let l = outer_rect.0.saturating_add(m);
    let t = outer_rect.1.saturating_add(m);
    let r = outer_rect.2.saturating_sub(m).max(l.saturating_add(1));
    let b = outer_rect.3.saturating_sub(m).max(t.saturating_add(1));
    (l, t, r, b)
}

/// Expands an inner visual placement `(vis_x, vis_y, vis_w, vis_h)` outward by `shadow_margin_phys`
/// on all four sides to yield the outer transparent custom-shadow window bounds `(x, y, w, h)`.
pub fn expand_visual_bounds_by_shadow_margin(
    vis_x: i32,
    vis_y: i32,
    vis_w: i32,
    vis_h: i32,
    shadow_margin_phys: i32,
) -> (i32, i32, i32, i32) {
    let m = shadow_margin_phys.max(0);
    let pad = m.saturating_mul(2);
    (
        vis_x.saturating_sub(m),
        vis_y.saturating_sub(m),
        vis_w.max(24).saturating_add(pad),
        vis_h.max(24).saturating_add(pad),
    )
}

/// Positive host-relative geometry for the 8-direction borderless resize handles rendered inside
/// the outer shadow-host container.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResizeHandleLayout {
    pub outer_hit_slop: f32,
    pub handle_inset: f32,
    pub edge_thickness: f32,
    pub corner_span: f32,
    pub edge_clear: f32,
    pub needs_alpha_hit_surface: bool,
}

/// Computes non-overlapping, strictly positive host-relative geometry for the 8 borderless resize
/// handles from `shadow_margin_logical`.
pub fn compute_resize_handle_layout(shadow_margin_logical: f32) -> ResizeHandleLayout {
    let margin = if shadow_margin_logical.is_finite() {
        shadow_margin_logical.max(0.0)
    } else {
        0.0
    };
    let outer = margin.min(RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL);
    let has_outer_band = outer > 0.0;
    let edge_inner = if has_outer_band { 5.0 } else { 6.0 };
    let corner_inner = if has_outer_band { 10.0 } else { 12.0 };
    let handle_inset = (margin - outer).max(0.0);
    let corner_span = outer + corner_inner;
    ResizeHandleLayout {
        outer_hit_slop: outer,
        handle_inset,
        edge_thickness: outer + edge_inner,
        corner_span,
        edge_clear: handle_inset + corner_span,
        needs_alpha_hit_surface: has_outer_band,
    }
}

/// Builds the interactive hit-test [`RoundedBox`] for the main floating window by optionally
/// expanding `visual_rect` outward by `resize_hit_slop_phys` during full-panel resize mode.
pub fn main_window_interactive_box(
    visual_rect: ScreenRect,
    corner_radius_phys: i32,
    resize_hit_slop_phys: i32,
) -> RoundedBox {
    let (l, t, r, b) = visual_rect;
    let radius = corner_radius_phys.max(0);
    let slop = resize_hit_slop_phys.max(0);
    if slop == 0 {
        return RoundedBox {
            left: l,
            top: t,
            right: r,
            bottom: b,
            radius,
        };
    }
    RoundedBox {
        left: l.saturating_sub(slop),
        top: t.saturating_sub(slop),
        right: r.saturating_add(slop),
        bottom: b.saturating_add(slop),
        radius: radius / 2,
    }
}

/// Notified when the main window's native size-move loop ends, on the thread that ran it; must
/// return without blocking.
pub type SizeMoveEndSink = Arc<dyn Fn() + Send + Sync + 'static>;

/// Shared DPI-aware custom shadow margins, corner radii, stage-aware minimum visual dimensions,
/// capture-protection flag, and active popup card hit-test bounds coordinated across
/// `window-frame` and `window-focus` backends.
pub struct WindowChromeMetrics {
    shadow_margin_logical_x100: AtomicI32,
    corner_radius_logical_x100: AtomicI32,
    resize_hit_slop_logical_x100: AtomicI32,
    shadow_margin_fallback_phys: AtomicI32,
    corner_radius_fallback_phys: AtomicI32,
    min_visual_w_logical_x100: AtomicI32,
    min_visual_h_logical_x100: AtomicI32,
    max_visual_w_logical_x100: AtomicI32,
    max_visual_h_logical_x100: AtomicI32,
    tray_shadow_margin_phys: AtomicI32,
    desired_capture_protection: AtomicBool,
    main_os_size_move_active: AtomicBool,
    size_move_end_sink: Mutex<Option<SizeMoveEndSink>>,
    hover_card_rect_phys: Mutex<Option<ScreenRect>>,
    transient_popup_hit_rects_phys: Mutex<Option<(ScreenRect, Option<ScreenRect>)>>,
}

impl Default for WindowChromeMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowChromeMetrics {
    pub const fn new() -> Self {
        Self {
            shadow_margin_logical_x100: AtomicI32::new(-1),
            corner_radius_logical_x100: AtomicI32::new(-1),
            resize_hit_slop_logical_x100: AtomicI32::new(0),
            shadow_margin_fallback_phys: AtomicI32::new(0),
            corner_radius_fallback_phys: AtomicI32::new(0),
            min_visual_w_logical_x100: AtomicI32::new(3800),
            min_visual_h_logical_x100: AtomicI32::new(3800),
            max_visual_w_logical_x100: AtomicI32::new(128_000),
            max_visual_h_logical_x100: AtomicI32::new(140_000),
            tray_shadow_margin_phys: AtomicI32::new(0),
            desired_capture_protection: AtomicBool::new(false),
            main_os_size_move_active: AtomicBool::new(false),
            size_move_end_sink: Mutex::new(None),
            hover_card_rect_phys: Mutex::new(None),
            transient_popup_hit_rects_phys: Mutex::new(None),
        }
    }

    pub fn record_main_chrome(&self, phys_shadow_margin: i32, phys_corner_radius: i32, dpi: u32) {
        let clamped_margin = phys_shadow_margin.max(0);
        let clamped_radius = phys_corner_radius.max(0);
        self.shadow_margin_fallback_phys
            .store(clamped_margin, Ordering::Release);
        self.corner_radius_fallback_phys
            .store(clamped_radius, Ordering::Release);
        self.shadow_margin_logical_x100
            .store(phys_to_logical_x100(clamped_margin, dpi), Ordering::Release);
        self.corner_radius_logical_x100
            .store(phys_to_logical_x100(clamped_radius, dpi), Ordering::Release);
    }

    pub fn record_main_chrome_logical(
        &self,
        logical_shadow_margin: f32,
        logical_corner_radius: f32,
    ) {
        let margin_x100 = if logical_shadow_margin.is_finite() {
            (logical_shadow_margin.max(0.0) * 100.0).round() as i32
        } else {
            0
        };
        let radius_x100 = if logical_corner_radius.is_finite() {
            (logical_corner_radius.max(0.0) * 100.0).round() as i32
        } else {
            0
        };
        self.shadow_margin_logical_x100
            .store(margin_x100, Ordering::Release);
        self.corner_radius_logical_x100
            .store(radius_x100, Ordering::Release);
    }

    pub fn main_shadow_margin_phys(&self, dpi: u32) -> i32 {
        let logical = self.shadow_margin_logical_x100.load(Ordering::Acquire);
        if logical >= 0 {
            logical_x100_to_phys(logical, dpi)
        } else {
            self.shadow_margin_fallback_phys.load(Ordering::Acquire)
        }
    }

    pub fn main_corner_radius_phys(&self, dpi: u32) -> i32 {
        let logical = self.corner_radius_logical_x100.load(Ordering::Acquire);
        if logical >= 0 {
            logical_x100_to_phys(logical, dpi)
        } else {
            self.corner_radius_fallback_phys.load(Ordering::Acquire)
        }
    }

    pub fn set_main_resize_hit_slop_logical(&self, slop_logical: f32) {
        let slop_x100 = if slop_logical.is_finite() {
            (slop_logical.clamp(0.0, RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL) * 100.0).round() as i32
        } else {
            0
        };
        self.resize_hit_slop_logical_x100
            .store(slop_x100, Ordering::Release);
    }

    pub fn main_resize_hit_slop_phys(&self, dpi: u32) -> i32 {
        let margin = self.main_shadow_margin_phys(dpi);
        if margin <= 0 {
            return 0;
        }
        let slop_x100 = self.resize_hit_slop_logical_x100.load(Ordering::Acquire);
        if slop_x100 <= 0 {
            0
        } else {
            logical_x100_to_phys(slop_x100, dpi).min(margin)
        }
    }

    pub fn set_main_min_visual_size_logical(&self, min_logical_w: f32, min_logical_h: f32) {
        let w_x100 = if min_logical_w.is_finite() {
            (min_logical_w.clamp(24.0, 4096.0) * 100.0).round() as i32
        } else {
            3800
        };
        let h_x100 = if min_logical_h.is_finite() {
            (min_logical_h.clamp(24.0, 4096.0) * 100.0).round() as i32
        } else {
            3800
        };
        self.min_visual_w_logical_x100
            .store(w_x100, Ordering::Release);
        self.min_visual_h_logical_x100
            .store(h_x100, Ordering::Release);
    }

    pub fn main_min_visual_size_logical(&self) -> (f32, f32) {
        let w = self.min_visual_w_logical_x100.load(Ordering::Acquire) as f32 / 100.0;
        let h = self.min_visual_h_logical_x100.load(Ordering::Acquire) as f32 / 100.0;
        (w.max(24.0), h.max(24.0))
    }

    pub fn main_min_visual_size_phys(&self, dpi: u32) -> (i32, i32) {
        let w_x100 = self.min_visual_w_logical_x100.load(Ordering::Acquire);
        let h_x100 = self.min_visual_h_logical_x100.load(Ordering::Acquire);
        (
            logical_x100_to_phys(w_x100, dpi).max(24),
            logical_x100_to_phys(h_x100, dpi).max(24),
        )
    }

    pub fn set_main_max_visual_size_logical(&self, max_logical_w: f32, max_logical_h: f32) {
        let w_x100 = if max_logical_w.is_finite() {
            (max_logical_w.clamp(24.0, 8192.0) * 100.0).round() as i32
        } else {
            128_000
        };
        let h_x100 = if max_logical_h.is_finite() {
            (max_logical_h.clamp(24.0, 8192.0) * 100.0).round() as i32
        } else {
            140_000
        };
        self.max_visual_w_logical_x100
            .store(w_x100, Ordering::Release);
        self.max_visual_h_logical_x100
            .store(h_x100, Ordering::Release);
    }

    pub fn main_max_visual_size_logical(&self) -> (f32, f32) {
        let w = self.max_visual_w_logical_x100.load(Ordering::Acquire) as f32 / 100.0;
        let h = self.max_visual_h_logical_x100.load(Ordering::Acquire) as f32 / 100.0;
        (w.max(24.0), h.max(24.0))
    }

    pub fn set_tray_shadow_margin_phys(&self, phys_margin: i32) {
        self.tray_shadow_margin_phys
            .store(phys_margin.max(0), Ordering::Release);
    }

    pub fn tray_shadow_margin_phys(&self) -> i32 {
        self.tray_shadow_margin_phys.load(Ordering::Acquire)
    }

    pub fn set_desired_capture_protection(&self, enabled: bool) {
        self.desired_capture_protection
            .store(enabled, Ordering::Release);
    }

    pub fn desired_capture_protection(&self) -> bool {
        self.desired_capture_protection.load(Ordering::Acquire)
    }

    pub fn set_hover_card_rect_phys(&self, rect: Option<ScreenRect>) {
        if let Ok(mut slot) = self.hover_card_rect_phys.lock() {
            *slot = rect;
        }
    }

    pub fn hover_card_rect_phys(&self) -> Option<ScreenRect> {
        self.hover_card_rect_phys.lock().ok().and_then(|slot| *slot)
    }

    pub fn set_main_os_size_move_active(&self, active: bool) {
        let was_active = self.main_os_size_move_active.swap(active, Ordering::AcqRel);
        if was_active && !active {
            let sink = self
                .size_move_end_sink
                .lock()
                .ok()
                .and_then(|slot| slot.clone());
            if let Some(sink) = sink {
                sink();
            }
        }
    }

    /// Sets (`Some`) or clears (`None`) the observer told when a native size-move loop ends.
    pub fn set_size_move_end_sink(&self, sink: Option<SizeMoveEndSink>) {
        if let Ok(mut slot) = self.size_move_end_sink.lock() {
            *slot = sink;
        }
    }

    pub fn is_main_os_size_move_active(&self) -> bool {
        self.main_os_size_move_active.load(Ordering::Acquire)
    }

    pub fn set_transient_popup_hit_rects_phys(
        &self,
        rects: Option<(ScreenRect, Option<ScreenRect>)>,
    ) {
        if let Ok(mut slot) = self.transient_popup_hit_rects_phys.lock() {
            *slot = rects;
        }
    }

    pub fn transient_popup_hit_rects_phys(&self) -> Option<(ScreenRect, Option<ScreenRect>)> {
        self.transient_popup_hit_rects_phys
            .lock()
            .ok()
            .and_then(|slot| *slot)
    }

    pub fn is_point_in_transient_popup_hit_rects(&self, x: i32, y: i32) -> Option<bool> {
        let (primary, secondary) = self.transient_popup_hit_rects_phys()?;
        let in_rect = |r: ScreenRect| x >= r.0 && x < r.2 && y >= r.1 && y < r.3;
        Some(in_rect(primary) || secondary.is_some_and(in_rect))
    }
}

/// Process-wide singleton [`WindowRoleRegistry`] shared across platform backends.
pub fn global_window_roles() -> &'static WindowRoleRegistry {
    static GLOBAL_ROLES: WindowRoleRegistry = WindowRoleRegistry::new();
    &GLOBAL_ROLES
}

/// Process-wide singleton [`WindowChromeMetrics`] shared across platform backends.
pub fn global_window_chrome() -> &'static WindowChromeMetrics {
    static GLOBAL_CHROME: WindowChromeMetrics = WindowChromeMetrics::new();
    &GLOBAL_CHROME
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use cbx_domain::CUSTOM_SHADOW_MARGIN_LOGICAL;

    use super::*;

    #[test]
    fn five_role_registry_enforces_strict_mutual_exclusion() {
        let reg = WindowRoleRegistry::new();
        reg.register(WindowRole::Main, 100);
        reg.register(WindowRole::HoverPreview, 200);
        reg.register(WindowRole::TrayMenu, 300);
        reg.register(WindowRole::PinSticker, 400);
        reg.register(WindowRole::FreezeCurtain, 500);

        assert_eq!(reg.get(WindowRole::Main), 100);
        assert_eq!(reg.role_of(500), Some(WindowRole::FreezeCurtain));
        assert!(reg.is_reserved_for_other_role(500, WindowRole::Main));

        reg.register(WindowRole::Main, 200);
        assert_eq!(reg.get(WindowRole::Main), 200);
        assert_eq!(reg.get(WindowRole::HoverPreview), 0);
    }

    #[test]
    fn chrome_metrics_scale_across_heterogeneous_dpi() {
        let chrome = WindowChromeMetrics::new();
        chrome.record_main_chrome(78, 21, 144);
        assert_eq!(chrome.main_shadow_margin_phys(96), 52);

        chrome.set_main_max_visual_size_logical(640.0, 1400.0);
        assert_eq!(chrome.main_max_visual_size_logical(), (640.0, 1400.0));
        chrome.set_main_max_visual_size_logical(f32::NAN, -10.0);
        assert_eq!(chrome.main_max_visual_size_logical(), (1280.0, 24.0));
        chrome.set_main_max_visual_size_logical(99_999.0, f32::INFINITY);
        assert_eq!(chrome.main_max_visual_size_logical(), (8192.0, 1400.0));
        assert_eq!(chrome.main_shadow_margin_phys(192), 104);
        assert_eq!(chrome.main_corner_radius_phys(96), 14);
    }

    #[test]
    fn counterexample_dual_pane_min_track_size_blocks_sub_560_narrowing_bounce() {
        let chrome = WindowChromeMetrics::new();
        chrome.record_main_chrome(14, 14, 96);
        chrome.set_main_min_visual_size_logical(560.0, 320.0);

        let outer_96 = compute_min_track_outer_size(
            chrome.main_min_visual_size_phys(96),
            chrome.main_shadow_margin_phys(96),
            (0, 0),
        );
        assert_eq!(outer_96, (588, 348));

        let outer_192 = compute_min_track_outer_size(
            chrome.main_min_visual_size_phys(192),
            chrome.main_shadow_margin_phys(192),
            (0, 0),
        );
        assert_eq!(outer_192, (1176, 696));
    }

    #[test]
    fn property_stage_min_track_outer_size_is_monotonic_across_stages_and_dpi() {
        let stages = [(38.0_f32, 38.0_f32), (280.0, 320.0), (560.0, 320.0)];
        let chrome = WindowChromeMetrics::new();
        chrome.record_main_chrome(14, 14, 96);

        for dpi in [96_u32, 120, 144, 168, 192, 240, 288] {
            let margin = chrome.main_shadow_margin_phys(dpi);
            let mut prev_w = 0;
            let mut prev_h = 0;
            for (lw, lh) in stages {
                chrome.set_main_min_visual_size_logical(lw, lh);
                let vis_phys = chrome.main_min_visual_size_phys(dpi);
                let (ow, oh) = compute_min_track_outer_size(vis_phys, margin, (2, 4));
                assert_eq!(ow, vis_phys.0 + margin * 2 + 2);
                assert_eq!(oh, vis_phys.1 + margin * 2 + 4);
                assert!(ow >= prev_w);
                assert!(oh >= prev_h);
                prev_w = ow;
                prev_h = oh;
            }
        }
    }

    #[test]
    fn property_expand_and_inset_visual_bounds_by_shadow_margin_roundtrip_symmetrically() {
        for margin in [0_i32, 14, 21, 28, 42] {
            for (vx, vy, vw, vh) in [
                (0, 0, 38, 58),
                (1820, 460, 76, 116),
                (-1920, 120, 336, 520),
                (640, 240, 700, 480),
            ] {
                let (ox, oy, ow, oh) =
                    expand_visual_bounds_by_shadow_margin(vx, vy, vw, vh, margin);
                let outer_rect = (ox, oy, ox + ow, oy + oh);
                let inner = inset_visual_rect_by_shadow_margin(outer_rect, margin);
                assert_eq!(inner, (vx, vy, vx + vw, vy + vh));
            }
        }
    }

    #[test]
    fn counterexample_outer_resize_handle_band_straddles_border_and_prevents_outside_click_miss() {
        let layout = compute_resize_handle_layout(CUSTOM_SHADOW_MARGIN_LOGICAL);
        assert_eq!(layout.outer_hit_slop, RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL);
        assert_eq!(layout.handle_inset, 8.0);
        assert_eq!(layout.edge_thickness, 11.0);
        assert_eq!(layout.corner_span, 16.0);
        assert_eq!(layout.edge_clear, 24.0);
        assert!(layout.needs_alpha_hit_surface);
        assert!(layout.edge_thickness - layout.outer_hit_slop <= 5.0);

        let visual_rect = (100, 100, 436, 540);
        let full_panel_box = main_window_interactive_box(visual_rect, 14, 6);
        let capsule_box = main_window_interactive_box(visual_rect, 14, 0);

        for pt in [(268, 98), (438, 320), (100, 100), (436, 540), (98, 98)] {
            assert!(!capsule_box.contains_point(pt.0, pt.1, true));
            assert!(full_panel_box.contains_point(pt.0, pt.1, true));
        }
        assert!(!full_panel_box.contains_point(268, 90, true));
        assert!(!full_panel_box.contains_point(88, 88, true));
    }

    #[test]
    fn property_resize_handle_layout_and_interactive_box_preserve_invariants() {
        for margin in [
            f32::NAN,
            f32::INFINITY,
            -8.0_f32,
            0.0,
            2.0,
            6.0,
            10.0,
            14.0,
            24.0,
        ] {
            let layout = compute_resize_handle_layout(margin);
            let safe_margin = if margin.is_finite() {
                margin.max(0.0)
            } else {
                0.0
            };
            assert!(layout.outer_hit_slop >= 0.0);
            assert!(layout.outer_hit_slop <= safe_margin);
            assert!(layout.outer_hit_slop <= RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL);
            assert!(layout.handle_inset >= 0.0);
            assert!(layout.edge_thickness >= 6.0);
            assert!(layout.corner_span >= 12.0);
            assert!((layout.edge_clear - (layout.handle_inset + layout.corner_span)).abs() < 1e-5);
            assert_eq!(layout.needs_alpha_hit_surface, safe_margin > 0.0);
        }

        let chrome = WindowChromeMetrics::new();
        chrome.record_main_chrome_logical(14.0, 14.0);
        chrome.set_main_resize_hit_slop_logical(RESIZE_HANDLE_OUTER_HIT_SLOP_LOGICAL);
        for dpi in [96_u32, 120, 144, 192, 288] {
            let margin_phys = chrome.main_shadow_margin_phys(dpi);
            let slop_phys = chrome.main_resize_hit_slop_phys(dpi);
            assert!(slop_phys > 0);
            assert!(slop_phys <= margin_phys);
            let visual_rect = (
                200,
                160,
                200 + 336 * (dpi as i32) / 96,
                160 + 440 * (dpi as i32) / 96,
            );
            let radius_phys = chrome.main_corner_radius_phys(dpi);
            let ibox = main_window_interactive_box(visual_rect, radius_phys, slop_phys);
            let mid_x = (visual_rect.0 + visual_rect.2) / 2;
            let mid_y = (visual_rect.1 + visual_rect.3) / 2;
            assert!(ibox.contains_point(mid_x, visual_rect.1 - slop_phys, true));
            assert!(ibox.contains_point(mid_x, visual_rect.3 + slop_phys - 1, true));
            assert!(ibox.contains_point(visual_rect.0 - slop_phys, mid_y, true));
            assert!(ibox.contains_point(visual_rect.2 + slop_phys - 1, mid_y, true));
            assert!(!ibox.contains_point(mid_x, visual_rect.1 - slop_phys - 1, true));
            assert!(!ibox.contains_point(mid_x, visual_rect.3 + slop_phys, true));
            assert!(!ibox.contains_point(visual_rect.0 - slop_phys - 1, mid_y, true));
            assert!(!ibox.contains_point(visual_rect.2 + slop_phys, mid_y, true));
        }

        chrome.record_main_chrome_logical(0.0, 14.0);
        assert_eq!(chrome.main_resize_hit_slop_phys(96), 0);
        assert_eq!(chrome.main_resize_hit_slop_phys(192), 0);
    }

    #[test]
    fn counterexample_all_registered_handles_covers_every_auxiliary_role_and_multi_stickers() {
        let reg = WindowRoleRegistry::new();
        reg.register(WindowRole::Main, 0x1001);
        reg.register(WindowRole::HoverPreview, 0x2002);
        reg.register(WindowRole::TrayMenu, 0x3003);
        reg.register(WindowRole::FreezeCurtain, 0x4004);
        reg.register(WindowRole::PinSticker, 0x5001);
        reg.register(WindowRole::PinSticker, 0x5002);

        let handles = reg.all_registered_handles();
        assert_eq!(
            handles,
            vec![0x1001, 0x2002, 0x3003, 0x4004, 0x5001, 0x5002]
        );

        reg.unregister_handle(0x5001);
        assert_eq!(
            reg.all_registered_handles(),
            vec![0x1001, 0x2002, 0x3003, 0x4004, 0x5002]
        );
    }

    #[test]
    fn property_all_registered_handles_are_nonzero_unique_and_match_role_queries() {
        let roles = [
            WindowRole::Main,
            WindowRole::HoverPreview,
            WindowRole::TrayMenu,
            WindowRole::FreezeCurtain,
            WindowRole::PinSticker,
        ];
        for seed in 1_usize..=24 {
            let reg = WindowRoleRegistry::new();
            for step in 0..16_usize {
                let role = roles[(seed + step * 3) % roles.len()];
                let handle = ((seed * 31 + step * 7) % 11) * 16;
                if step % 5 == 0 {
                    reg.unregister_handle(handle);
                } else {
                    reg.register(role, handle);
                }
                let all = reg.all_registered_handles();
                let mut dedup = BTreeSet::new();
                for &h in &all {
                    assert_ne!(h, 0);
                    assert!(dedup.insert(h));
                    assert!(reg.role_of(h).is_some());
                }
                for &r in &roles {
                    let single = reg.get(r);
                    if single != 0 {
                        assert!(all.contains(&single));
                    }
                }
                for sticker in reg.pin_stickers() {
                    assert!(all.contains(&sticker));
                }
            }
        }
    }

    #[test]
    fn counterexample_main_os_size_move_and_transient_popup_hit_rects_roundtrip() {
        let chrome = WindowChromeMetrics::new();
        assert!(!chrome.is_main_os_size_move_active());
        chrome.set_main_os_size_move_active(true);
        assert!(chrome.is_main_os_size_move_active());
        chrome.set_main_os_size_move_active(false);
        assert!(!chrome.is_main_os_size_move_active());

        assert_eq!(chrome.is_point_in_transient_popup_hit_rects(500, 250), None);
        let main = (480, 200, 688, 468);
        let sub = (186, 200, 480, 467);
        chrome.set_transient_popup_hit_rects_phys(Some((main, None)));
        assert_eq!(
            chrome.is_point_in_transient_popup_hit_rects(520, 260),
            Some(true)
        );
        assert_eq!(
            chrome.is_point_in_transient_popup_hit_rects(240, 260),
            Some(false)
        );

        chrome.set_transient_popup_hit_rects_phys(Some((main, Some(sub))));
        assert_eq!(
            chrome.is_point_in_transient_popup_hit_rects(240, 260),
            Some(true)
        );
        assert_eq!(
            chrome.is_point_in_transient_popup_hit_rects(520, 260),
            Some(true)
        );
        assert_eq!(
            chrome.is_point_in_transient_popup_hit_rects(100, 260),
            Some(false)
        );

        chrome.set_transient_popup_hit_rects_phys(None);
        assert_eq!(chrome.is_point_in_transient_popup_hit_rects(520, 260), None);
    }
}
