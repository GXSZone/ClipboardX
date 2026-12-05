mod actions;
mod dialogs;
mod drag_paste;
mod list_view;
pub mod preview;
mod undo;

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use clipboardx_core::inspector::parse_data_image_uri;
use clipboardx_model::{
    AppConfig, ClipItem, ClipItemId, ClipKind, ClipSummary, FilterTab, Group, GroupId, LayoutSpec,
    PinMoveDirection, SmartSubtype, VaultEntry, VaultEntryId,
};
use clipboardx_platform::{AutofillAction, is_native_drag_active};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Bounds, Context, Entity, FocusHandle, Focusable, Image, ImageFormat, ListAlignment,
    ListState, MouseButton, MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, Subscription,
    Task, Window, canvas, div, px,
};
use rust_i18n::t;

use crate::history::actions::search_debounce_delay_ms;
use crate::history::dialogs::RightPaneCtx;
use crate::history::drag_paste::MultiSelection;
use crate::history::list_view::{PanelChromeCtx, compute_filter_track_geometry};
use crate::history::preview::{PreparedPreview, clamp_textarea_preview_text, decode_base64_bytes};
use crate::history::undo::{DeletedClipUndoStack, UNDO_TTL};
use crate::icons::sync_readonly_textarea;
use crate::shell::hover_preview_popup::HoverPreviewContent;
use crate::shell::spring::{SpringConfig, SpringState};
use crate::state::AppRuntime;
use crate::theme::{
    LiquidPillSpring, ThemePalette, lerp_f32, sync_component_theme, ui_font_family,
};
use crate::vault::VaultUiState;

pub(super) const WARM_THUMB_BATCH: usize = 2;
pub(super) const TAB_HOVER_DWELL_MS: u64 = 55;
pub(super) const SLIM_LIST_TOP_LOGICAL_Y: f32 = 96.0;
pub(super) const INITIAL_FETCH_LIMIT: usize = 120;
pub(super) const MAX_FETCH_LIMIT: usize = 2400;
pub(super) const SEARCH_DEBOUNCE_MS: u64 = 60;

#[inline]
pub(super) fn spx(ui_scale: f32, base: f32) -> f32 {
    ((base * ui_scale) * 2.0).round() / 2.0
}

/// Target item kind for the slim-mode external hover preview popup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoverPreviewTarget {
    Clip(ClipItemId),
    Vault(VaultEntryId),
}

/// Request payload emitted when hovering or keyboard-navigating rows in slim mode.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HoverPreviewRequest {
    pub target: HoverPreviewTarget,
    /// Logical vertical center of the row inside the main panel's visual shell.
    pub row_visual_center_y: f32,
    /// Whether triggered by keyboard navigation (`Up` / `Down`) for zero-debounce display.
    pub immediate: bool,
}

/// Window action requested by the panel view to the shell controller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PanelRequest {
    HideWindow,
    AfterPaste,
    OpenSettings,
    OpenSettingsAbout,
    ToggleCompact,
    ToggleWindowPin,
    PinToScreen(ClipItemId),
    HoverPreview(Option<HoverPreviewRequest>),
}

#[derive(Debug, Clone)]
pub(super) enum RowEntry {
    Clip(ClipSummary),
    Vault(VaultEntry),
}

#[derive(Debug, Clone)]
pub(super) struct ContextMenuState {
    pub(super) row_index: usize,
    pub(super) position: Point<Pixels>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ContextMenuTone {
    Primary,
    AccentBlue,
    AccentPurple,
    Danger,
}

impl ContextMenuTone {
    pub(super) fn resolve(self, palette: &ThemePalette) -> gpui_kit::Hsla {
        match self {
            Self::Primary => palette.text_primary,
            Self::AccentBlue => palette.accent_blue,
            Self::AccentPurple => palette.accent_purple,
            Self::Danger => palette.accent_red,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TextCleanTransform {
    Trim,
    SingleLine,
    Lowercase,
    Uppercase,
}

#[derive(Debug, Clone)]
pub(super) enum ContextMenuAction {
    ClipPaste {
        id: ClipItemId,
        plain: bool,
    },
    ClipCopyOnly(ClipItemId),
    ClipCopyFilePaths(ClipItemId),
    ClipCleanPaste {
        id: ClipItemId,
        mode: TextCleanTransform,
    },
    ClipPinToScreen(ClipItemId),
    ClipToggleTopPin {
        id: ClipItemId,
        is_top_pinned: bool,
    },
    ClipMovePinned {
        id: ClipItemId,
        direction: PinMoveDirection,
    },
    ClipCopyOcr(String),
    ClipToggleFavorite(ClipItemId),
    ClipEditAlias,
    ClipAssignGroup,
    ClipEditContent,
    ClipDelete(ClipItemId),
    VaultAutofill {
        entry: VaultEntry,
        action: AutofillAction,
    },
    VaultEdit(VaultEntry),
    VaultDelete(VaultEntryId),
}

#[derive(Debug, Clone)]
pub(super) struct ContextMenuItem {
    pub(super) id: &'static str,
    pub(super) icon: IconName,
    pub(super) label: String,
    pub(super) tone: ContextMenuTone,
    pub(super) action: ContextMenuAction,
}

#[derive(Debug, Clone)]
pub(super) enum ContextMenuEntry {
    Action(ContextMenuItem),
    CleanPasteBar { id: ClipItemId },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct ContextMenuLayout {
    pub(super) left: f32,
    pub(super) top: f32,
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) flipped_upward: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct RowIconDragState {
    pub(super) item_id: ClipItemId,
    pub(super) source_row_index: usize,
    pub(super) is_top_pinned: bool,
    pub(super) start_pos: Point<Pixels>,
    pub(super) active: bool,
    pub(super) target_pinned_index: Option<usize>,
}

/// RAII re-entrancy guard ensuring at most one modal OS `DoDragDrop` loop is active at a time.
pub(super) struct NativeDragFlightGuard(Arc<AtomicBool>);

impl NativeDragFlightGuard {
    pub(super) fn try_acquire(flag: &Arc<AtomicBool>) -> Option<Self> {
        flag.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .ok()
            .map(|_| Self(Arc::clone(flag)))
    }
}

impl Drop for NativeDragFlightGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone)]
pub(super) struct ToastBanner {
    pub(super) message: String,
    pub(super) shown_at: Instant,
    pub(super) undoable: bool,
}

/// Computes the next `(active_index, pointer_hovered_index)` on row hover enter/leave:
/// - Hovering into a row updates both `active_index` and `pointer_hovered_index`.
/// - Leaving a row clears only `pointer_hovered_index` (when it matches `idx`) while keeping
///   `active_index` pinned on the last hovered row so the single `bg_hover` highlight & preview stay put.
pub(crate) fn next_hover_state(
    active_index: Option<usize>,
    pointer_hovered_index: Option<usize>,
    idx: usize,
    entered: bool,
) -> (Option<usize>, Option<usize>) {
    if entered {
        (Some(idx), Some(idx))
    } else if pointer_hovered_index == Some(idx) {
        (active_index, None)
    } else {
        (active_index, pointer_hovered_index)
    }
}

/// Resolves the active row index after a list refresh while locking onto `anchored_clip_id`
/// whenever present (so `move_to_top_on_use` or background reorders never silently shift focus
/// onto an unrelated entry).
pub(crate) fn resolve_anchored_active_index(
    rows: &[RowEntry],
    prev_index: Option<usize>,
    anchored_clip_id: Option<ClipItemId>,
) -> Option<usize> {
    if rows.is_empty() {
        return None;
    }
    if let Some(target_id) = anchored_clip_id
        && let Some(pos) = rows
            .iter()
            .position(|row| matches!(row, RowEntry::Clip(summary) if summary.id == target_id))
    {
        return Some(pos);
    }
    match prev_index {
        None => Some(0),
        Some(idx) if idx >= rows.len() => Some(rows.len() - 1),
        Some(idx) => Some(idx),
    }
}

/// Continuous visual interpolation state while morphing between slim (`open = 0.0`)
/// and dual-pane (`open = 1.0`) layouts inside the floating shell.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DrawerTransitionVisual {
    /// Eased openness factor in `[0.0, 1.0]`: `0.0` matches slim pixel-for-pixel,
    /// `1.0` matches dual-pane pixel-for-pixel.
    pub open: f32,
    /// Current outer shell logical width for this animation frame.
    pub current_w: f32,
    /// Slim baseline logical width (`open = 0.0`).
    pub slim_w: f32,
    /// Dual-pane target logical width (`open = 1.0`).
    pub dual_w: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct DrawerLayoutMetrics {
    body_px: f32,
    body_gap: f32,
    left_w: f32,
    right_viewport_w: f32,
    target_right_w: f32,
    right_opacity: f32,
    right_slide_x: f32,
    extra_chrome_opacity: f32,
    show_right_drawer: bool,
}

/// Computes the invariant integer-aligned left-list island width shared across slim (`open = 0.0`),
/// transitioning, and dual-pane (`open = 1.0`) layouts so list rows never re-wrap, re-truncate,
/// or re-hint text during drawer expand/collapse.
pub(super) fn unified_left_list_width(slim_w: f32, dual_w: f32, min_left_w: f32) -> f32 {
    const SHELL_BORDER_X: f32 = 3.0;
    const BODY_PX: f32 = 11.0;
    const BODY_GAP: f32 = 10.0;
    const MIN_RIGHT_PANE_W: f32 = 300.0;

    let slim_inner_w = (slim_w - SHELL_BORDER_X - BODY_PX * 2.0).max(160.0);
    let dual_avail_w = (dual_w - SHELL_BORDER_X - BODY_PX * 2.0).max(min_left_w);
    let max_left_for_dual = (dual_avail_w - BODY_GAP - MIN_RIGHT_PANE_W).max(min_left_w);
    slim_inner_w.min(max_left_for_dual).floor()
}

fn compute_drawer_layout(
    dt: DrawerTransitionVisual,
    min_left_list_width: f32,
) -> DrawerLayoutMetrics {
    const SHELL_BORDER_X: f32 = 3.0; // `shell_el` outer `border(px(1.5))` consumes 1.5px left + 1.5px right
    let open = dt.open.clamp(0.0, 1.0);
    let body_px = 11.0;
    let body_gap = lerp_f32(0.0, 10.0, open);
    let slim_inner_w = (dt.slim_w - SHELL_BORDER_X - body_px * 2.0).max(120.0);
    let avail_w = (dt.current_w - SHELL_BORDER_X - body_px * 2.0).max(120.0);
    let dual_left_w = unified_left_list_width(dt.slim_w, dt.dual_w, min_left_list_width);
    let left_w = lerp_f32(slim_inner_w.floor(), dual_left_w, open).min(avail_w);
    let right_viewport_w = (avail_w - left_w - body_gap).max(0.0);
    let target_right_w =
        (dt.dual_w - SHELL_BORDER_X - body_px * 2.0 - dual_left_w - 10.0).max(160.0);
    let right_opacity = ((open - 0.10) / 0.72).clamp(0.0, 1.0);
    let right_slide_x = (1.0 - open) * 14.0;
    let extra_chrome_opacity = ((open - 0.52) / 0.42).clamp(0.0, 1.0);
    let show_right_drawer = open > 0.005 && right_viewport_w > 1.0;

    DrawerLayoutMetrics {
        body_px,
        body_gap,
        left_w,
        right_viewport_w,
        target_right_w,
        right_opacity,
        right_slide_x,
        extra_chrome_opacity,
        show_right_drawer,
    }
}

/// Primary clipboard & account-vault panel rendering both the 716x460 dual-pane layout
/// and the 342x460 slim single-column mode with 180ms VSync-driven smooth collapse animation,
/// 120Hz liquid sliding filter pill, floating glass islands, unified single hover-sticky highlight,
/// hover-to-switch tabs, instant image preview, multi-select batch actions, in-memory delete undo,
/// and glass context menus.
pub struct HistoryPanel {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) on_request: Rc<dyn Fn(PanelRequest)>,
    pub(super) focus_handle: FocusHandle,
    pub(super) search_input: Entity<InputState>,
    pub(super) alias_input: Entity<InputState>,
    pub(super) alias_editing_id: Option<ClipItemId>,
    pub(super) group_input: Entity<InputState>,
    pub(super) group_editing_id: Option<ClipItemId>,
    pub(super) content_input: Entity<TextareaState>,
    pub(super) content_editing_id: Option<ClipItemId>,
    pub(super) preview_textarea: Entity<TextareaState>,
    pub(super) group_popover_open: bool,
    pub(super) image_actual_size: bool,
    pub(super) vault_ui: VaultUiState,
    _subscriptions: Vec<Subscription>,
    pub(super) list_state: ListState,
    pub(super) list_viewport_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,

    pub(super) palette: ThemePalette,
    pub(super) is_slim: bool,
    pub(super) drawer_transition: Option<DrawerTransitionVisual>,
    pub(super) locked_shell_width: Rc<Cell<Option<f32>>>,
    pub(super) window_pinned: bool,

    pub(super) active_tab: FilterTab,
    pub(super) filter_pill: LiquidPillSpring,
    pub(super) selection_bar_spring: SpringState,
    pub(super) last_animated_active_index: Option<usize>,
    pub(super) popover_spring: SpringState,
    pub(super) last_group_popover_open: bool,
    pub(super) ui_spring_last_tick: Option<Instant>,
    pub(super) ui_spring_frame_scheduled: bool,
    pub(super) hover_tab_target: Option<FilterTab>,
    pub(super) hover_tab_task: Option<Task<()>>,
    pub(super) active_group: Option<GroupId>,
    pub(super) groups: Vec<Group>,
    pub(super) group_counts: HashMap<GroupId, usize>,
    pub(super) search_query: String,
    pub(super) pending_search_query: Option<String>,
    pub(super) search_debounce_task: Option<Task<()>>,
    pub(super) fetch_limit: usize,
    pub(super) rows: Rc<[RowEntry]>,
    pub(super) total_count: u64,
    pub(super) active_index: Option<usize>,
    pub(super) pointer_hovered_index: Option<usize>,
    pub(super) pressed_clip_id: Option<ClipItemId>,
    pub(super) multi_selection: MultiSelection,
    pub(super) undo_stack: DeletedClipUndoStack,
    pub(super) row_icon_drag: Option<RowIconDragState>,
    pub(super) native_drag_in_flight: Arc<AtomicBool>,
    pub(super) revealed_sensitive_id: Option<ClipItemId>,
    pub(super) context_menu: Option<ContextMenuState>,
    pub(super) selected_item: Option<ClipItem>,
    pub(super) prepared_preview: Option<PreparedPreview>,
    pub(super) item_cache: HashMap<ClipItemId, (ClipItem, PreparedPreview)>,
    pub(super) selected_vault: Option<VaultEntry>,
    pub(super) vault_initialized: bool,
    pub(super) vault_has_passphrase: bool,
    pub(super) cached_image: Option<(ClipItemId, Arc<Image>)>,
    pub(super) copied_feedback: Option<(String, Instant)>,
    pub(super) copied_clear_task: Option<Task<()>>,
    pub(super) toast_banner: Option<ToastBanner>,
    pub(super) toast_clear_task: Option<Task<()>>,
    pub(super) vault_delete_confirm_task: Option<Task<()>>,
}

impl Focusable for HistoryPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl HistoryPanel {
    /// Constructs a new panel bound to shared runtime state and window controls.
    pub fn new(
        runtime: Rc<AppRuntime>,
        on_request: Rc<dyn Fn(PanelRequest)>,
        locked_shell_width: Rc<Cell<Option<f32>>>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&palette, Some(window), cx);

        let is_slim = cfg.is_compact_mode;

        let focus_handle = cx.focus_handle();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("search.placeholder_slim").to_string())
        });
        let alias_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("preview.alias_placeholder").to_string())
        });
        let group_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("groups.create_placeholder").to_string())
        });
        let content_input = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(t!("editor.placeholder").to_string())
        });
        let preview_textarea = cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true));

        let vault_ui = VaultUiState::new(
            window,
            cx,
            |panel, window, cx| {
                panel.submit_vault_unlock_passphrase(window, cx);
            },
            |panel, window, cx| {
                panel.save_vault_editor(window, cx);
            },
        );

        let search_sub = cx.subscribe_in(&search_input, window, |this, state, ev, _window, cx| {
            if matches!(ev, InputEvent::Change) {
                let text = state.read(cx).value().to_string();
                this.schedule_search_query(text, cx);
            }
        });

        let alias_sub = cx.subscribe_in(&alias_input, window, |this, _state, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_alias_edit(window, cx);
            }
        });

        let group_sub = cx.subscribe_in(&group_input, window, |this, _state, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.commit_group_create(window, cx);
            }
        });

        window.focus(&focus_handle, cx);

        let mut panel = Self {
            runtime,
            on_request,
            focus_handle,
            search_input,
            alias_input,
            alias_editing_id: None,
            group_input,
            group_editing_id: None,
            content_input,
            content_editing_id: None,
            preview_textarea,
            group_popover_open: false,
            image_actual_size: false,
            vault_ui,
            _subscriptions: vec![search_sub, alias_sub, group_sub],
            list_state: ListState::new(0, ListAlignment::Top, px(240.0)).with_uniform_item_height(
                px(if is_slim {
                    cfg.scaled_slim_list_row_stride()
                } else {
                    cfg.scaled_list_row_stride()
                }),
            ),
            list_viewport_bounds: Rc::new(Cell::new(None)),
            palette,
            is_slim,
            drawer_transition: None,
            locked_shell_width,
            window_pinned: false,
            active_tab: FilterTab::All,
            filter_pill: LiquidPillSpring::new(0),
            selection_bar_spring: SpringState::new(0.0, 0.0, SpringConfig::snappy_reveal()),
            last_animated_active_index: None,
            popover_spring: SpringState::new(0.0, 0.0, SpringConfig::popover_bounce()),
            last_group_popover_open: false,
            ui_spring_last_tick: None,
            ui_spring_frame_scheduled: false,
            hover_tab_target: None,
            hover_tab_task: None,
            active_group: None,
            groups: Vec::new(),
            group_counts: HashMap::new(),
            search_query: String::new(),
            pending_search_query: None,
            search_debounce_task: None,
            fetch_limit: INITIAL_FETCH_LIMIT,
            rows: Rc::from([]),
            total_count: 0,
            active_index: None,
            pointer_hovered_index: None,
            pressed_clip_id: None,
            multi_selection: MultiSelection::new(),
            undo_stack: DeletedClipUndoStack::new(),
            row_icon_drag: None,
            native_drag_in_flight: Arc::new(AtomicBool::new(false)),
            revealed_sensitive_id: None,
            context_menu: None,
            selected_item: None,
            prepared_preview: None,
            item_cache: HashMap::new(),
            selected_vault: None,
            vault_initialized: false,
            vault_has_passphrase: false,
            cached_image: None,
            copied_feedback: None,
            copied_clear_task: None,
            toast_banner: None,
            toast_clear_task: None,
            vault_delete_confirm_task: None,
        };
        panel.refresh_items(cx);
        panel
    }

    /// Returns the effective virtualized list stride matching current slim vs dual mode.
    pub(super) fn effective_row_stride(&self, cfg: &AppConfig) -> f32 {
        if self.is_slim {
            cfg.scaled_slim_list_row_stride()
        } else {
            cfg.scaled_list_row_stride()
        }
    }

    /// Computes exact per-group item counts on demand when the group filter popover opens.
    pub(super) fn refresh_group_counts(&mut self) {
        self.group_counts.clear();
        for group in &self.groups {
            let count = self
                .runtime
                .service
                .query_summaries_with_context(FilterTab::All, Some(group.id), "", false, None, 5000)
                .map(|rows| rows.len())
                .unwrap_or(0);
            self.group_counts.insert(group.id, count);
        }
    }

    /// Returns `true` while any local Liquid Glass micro-motion spring is active.
    fn has_active_ui_springs(&self) -> bool {
        self.filter_pill.is_animating()
            || !self.selection_bar_spring.is_settled()
            || !self.popover_spring.is_settled()
    }

    /// Triggers a vertical mercury-bar pulse (`h: 22 -> 28 -> 22`) on active row changes,
    /// degrading cleanly to `0ms` rest when `smooth_animation` is `false`.
    fn trigger_selection_bar_pulse(&mut self, smooth_animation: bool) {
        self.selection_bar_spring = SpringState::new(0.0, 0.0, SpringConfig::snappy_reveal());
        if smooth_animation {
            self.selection_bar_spring.velocity = 46.0;
        }
    }

    /// Advances all active local Liquid Glass micro-motion springs in a single VSync step.
    fn step_ui_springs(&mut self) -> bool {
        let now = Instant::now();
        let dt = self
            .ui_spring_last_tick
            .map(|prev| now.saturating_duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 120.0)
            .clamp(1.0 / 240.0, 0.05);
        self.ui_spring_last_tick = Some(now);

        let pill_moving = self.filter_pill.tick_now();
        if !self.selection_bar_spring.is_settled() {
            self.selection_bar_spring.step(dt);
        }
        if !self.popover_spring.is_settled() {
            self.popover_spring.step(dt);
        }

        let active = pill_moving
            || !self.selection_bar_spring.is_settled()
            || !self.popover_spring.is_settled();
        if !active {
            self.ui_spring_last_tick = None;
        }
        active
    }

    /// Schedules a VSync-aligned `window.on_next_frame` callback while any Liquid Glass
    /// micro-motion spring (`LiquidPillSpring`, mercury selection bar, or group popover bounce)
    /// is active; halts automatically at rest (`0` idle CPU).
    fn schedule_ui_spring_frame(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.ui_spring_frame_scheduled || !self.has_active_ui_springs() {
            return;
        }
        self.ui_spring_frame_scheduled = true;
        if self.ui_spring_last_tick.is_none() {
            self.ui_spring_last_tick = Some(Instant::now());
        }
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.ui_spring_frame_scheduled = false;
                if panel.step_ui_springs() {
                    panel.schedule_ui_spring_frame(window, cx);
                }
                cx.notify();
            });
        });
    }

    /// Schedules search refresh: `0ms` immediate reset when clearing input, `60ms` debounce for typing.
    fn schedule_search_query(&mut self, text: String, cx: &mut Context<'_, Self>) {
        let delay_ms = search_debounce_delay_ms(&text);
        if delay_ms == 0 {
            self.pending_search_query = None;
            self.search_debounce_task = None;
            if text != self.search_query {
                self.search_query = text;
                self.fetch_limit = INITIAL_FETCH_LIMIT;
                self.active_index = None;
                self.pointer_hovered_index = None;
                self.multi_selection.clear();
                self.refresh_items_with_scroll(cx, true);
            }
            return;
        }
        if self.pending_search_query.as_deref() == Some(text.as_str())
            || (self.pending_search_query.is_none() && self.search_query == text)
        {
            return;
        }
        self.pending_search_query = Some(text.clone());
        self.search_debounce_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay_ms))
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.pending_search_query.as_deref() == Some(text.as_str()) {
                    panel.flush_pending_search(cx);
                }
            });
        }));
    }

    /// Synchronously applies any pending debounced search query (called before `Enter` / paste
    /// activation so fast typists never paste a stale pre-filter entry).
    pub(super) fn flush_pending_search(&mut self, cx: &mut Context<'_, Self>) -> bool {
        self.search_debounce_task = None;
        let pending = self.pending_search_query.take();
        let live_text = self.search_input.read(cx).value().to_string();
        let next = pending.unwrap_or(live_text);
        if next == self.search_query {
            return false;
        }
        self.search_query = next;
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.active_index = None;
        self.pointer_hovered_index = None;
        self.multi_selection.clear();
        self.refresh_items_with_scroll(cx, true);
        true
    }

    /// Shows a standard transient toast message (`3.6s`).
    pub(super) fn show_toast(&mut self, msg: String, cx: &mut Context<'_, Self>) {
        let now = Instant::now();
        self.toast_banner = Some(ToastBanner {
            message: msg,
            shown_at: now,
            undoable: false,
        });
        self.toast_clear_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(3600))
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.toast_banner.as_ref().is_some_and(|b| {
                    !b.undoable && b.shown_at.elapsed() >= Duration::from_millis(3500)
                }) {
                    panel.toast_banner = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Shows a deletion Undo toast (`30s` TTL aligned with the in-memory undo stack).
    pub(super) fn show_undo_toast(&mut self, msg: String, cx: &mut Context<'_, Self>) {
        let now = Instant::now();
        self.toast_banner = Some(ToastBanner {
            message: msg,
            shown_at: now,
            undoable: true,
        });
        self.toast_clear_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(UNDO_TTL).await;
            let _ = weak.update(cx, |panel, cx| {
                panel.undo_stack.prune_expired_at(Instant::now());
                if panel
                    .toast_banner
                    .as_ref()
                    .is_some_and(|b| b.undoable && b.shown_at.elapsed() >= UNDO_TTL)
                {
                    panel.toast_banner = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Pulls any queued transient Toast notification from `AppRuntime` and schedules auto-dismissal.
    pub fn sync_pending_toast(&mut self, cx: &mut Context<'_, Self>) {
        let Some(msg) = self.runtime.take_pending_toast() else {
            return;
        };
        self.show_toast(msg, cx);
    }

    pub fn is_slim(&self) -> bool {
        self.is_slim
    }

    /// Updates continuous slim <-> dual drawer transition visuals during the shell morph animation.
    pub fn set_drawer_transition(
        &mut self,
        transition: Option<DrawerTransitionVisual>,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_transition = transition;
        cx.notify();
    }

    /// Syncs the shell's pin-window (always-on-top / disable blur-hide) indicator into the top bar.
    pub fn set_window_pinned(&mut self, pinned: bool, cx: &mut Context<'_, Self>) {
        if self.window_pinned != pinned {
            self.window_pinned = pinned;
            cx.notify();
        }
    }

    /// Returns `true` while an inline form or context popover is open and blur-auto-hide must pause.
    pub fn is_editing_inline(&self) -> bool {
        self.is_editing_inline_form() || self.group_popover_open || self.context_menu.is_some()
    }

    /// Returns `true` while the user is dragging a clip row (pin reorder or OS native drag-out).
    pub fn is_dragging_clip(&self) -> bool {
        self.row_icon_drag.is_some()
            || self.native_drag_in_flight.load(Ordering::Acquire)
            || is_native_drag_active()
    }

    /// Returns `true` when focus loss should be ignored (editing form, active IME composition,
    /// active clip drag, or OS modal file dialog).
    pub fn is_blur_exempt(&self, window: &mut Window, cx: &mut App) -> bool {
        self.is_editing_inline_form()
            || self.has_active_ime_composition(window, cx)
            || self.is_dragging_clip()
            || self.runtime.has_active_modal_dialog()
    }

    /// Closes transient overlay popovers and clears multi-selection when the panel loses focus or hides.
    pub fn dismiss_transient_popovers(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let had = self.group_popover_open
            || self.context_menu.is_some()
            || !self.multi_selection.is_empty();
        self.group_popover_open = false;
        self.context_menu = None;
        self.multi_selection.clear();
        if had {
            cx.notify();
        }
        had
    }

    /// Returns `true` only for active inline text/vault editing forms (not transient dropdowns).
    pub fn is_editing_inline_form(&self) -> bool {
        self.alias_editing_id.is_some()
            || self.group_editing_id.is_some()
            || self.content_editing_id.is_some()
            || self.vault_ui.editor_open
    }

    /// Returns `true` while the top search input currently holds keyboard focus.
    pub fn is_search_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
    }

    /// Moves keyboard focus to the panel root without focusing the search text input,
    /// preserving keyboard navigation (`↑/↓`, `Enter`, `Esc`, `Ctrl+F`) while keeping the
    /// search bar visually calm on open.
    pub fn focus_panel_host(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    /// Restores focus to the panel host once the summon hotkey is physically released,
    /// without stealing focus from active subforms or focusing the search input automatically.
    pub fn focus_panel_host_if_unlocked(&self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.is_subform_focused(window, cx) {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// Reloads visible rows from `ClipboardService` and `VaultService` without moving the scroll viewport.
    pub fn refresh_items(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_items_with_scroll(cx, false);
    }

    #[cfg(test)]
    pub(crate) fn test_visible_row_count(&self) -> usize {
        self.rows.len()
    }

    #[cfg(test)]
    pub(crate) fn test_active_tab(&self) -> FilterTab {
        self.active_tab
    }

    #[cfg(test)]
    pub(crate) fn test_switch_filter_tab(&mut self, tab: FilterTab, cx: &mut Context<'_, Self>) {
        self.switch_filter_tab(tab, cx);
    }

    #[cfg(test)]
    pub(crate) fn test_set_search_query(&mut self, query: &str, cx: &mut Context<'_, Self>) {
        self.search_query = query.to_owned();
        self.pending_search_query = None;
        self.search_debounce_task = None;
        self.refresh_items(cx);
    }

    #[cfg(test)]
    pub(crate) fn test_first_clip_id(&self) -> Option<ClipItemId> {
        self.rows.iter().find_map(|row| match row {
            RowEntry::Clip(summary) => Some(summary.id),
            RowEntry::Vault(_) => None,
        })
    }

    #[cfg(test)]
    pub(crate) fn test_delete_clip_with_undo(
        &mut self,
        id: ClipItemId,
        cx: &mut Context<'_, Self>,
    ) {
        self.delete_clip_with_undo(id, cx);
    }

    #[cfg(test)]
    pub(crate) fn test_undo_last_delete(&mut self, cx: &mut Context<'_, Self>) {
        self.undo_last_delete(cx);
    }

    #[cfg(test)]
    pub(crate) fn test_has_undo_banner(&self) -> bool {
        self.toast_banner.as_ref().is_some_and(|b| b.undoable)
    }

    #[cfg(test)]
    pub(crate) fn test_selected_vault_is_some(&self) -> bool {
        self.selected_vault.is_some()
    }

    pub(super) fn refresh_items_with_scroll(
        &mut self,
        cx: &mut Context<'_, Self>,
        reset_scroll: bool,
    ) {
        let prev_scroll = self.list_state.logical_scroll_top();
        let anchored_clip_id = if reset_scroll {
            None
        } else {
            self.active_index
                .and_then(|idx| self.rows.get(idx))
                .and_then(|row| match row {
                    RowEntry::Clip(summary) => Some(summary.id),
                    RowEntry::Vault(_) => None,
                })
        };
        let cfg = self.runtime.snapshot_config();
        let tab = self.active_tab;
        let query = self.search_query.clone();
        let group = self.active_group;

        self.groups = self.runtime.service.list_groups().unwrap_or_default();
        self.pointer_hovered_index = None;

        if tab == FilterTab::Accounts
            && crate::shell::policy::supports_trusted_vault_keyring()
            && !self
                .runtime
                .vault
                .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
        {
            let _ = self
                .runtime
                .vault
                .try_unlock_trusted(cfg.vault_unlock_policy);
        }

        let vault_unlocked = self
            .runtime
            .vault
            .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes);
        self.vault_initialized = self.runtime.vault.exists();
        self.vault_has_passphrase = self.runtime.vault.has_passphrase_envelope();

        let mut combined = Vec::new();

        if tab == FilterTab::Accounts {
            if vault_unlocked {
                let entries = self
                    .runtime
                    .vault
                    .list_entries(&query, 200)
                    .unwrap_or_default();
                self.total_count = entries.len() as u64;
                for entry in entries {
                    combined.push(RowEntry::Vault(entry));
                }
            } else {
                self.total_count = 0;
            }
        } else {
            if tab == FilterTab::All
                && vault_unlocked
                && !query.trim().is_empty()
                && let Ok(vault_hits) = self.runtime.vault.list_entries(query.trim(), 5)
            {
                for entry in vault_hits {
                    combined.push(RowEntry::Vault(entry));
                }
            }
            let active_app = self.runtime.last_foreground_app_name();
            let clip_hits = self
                .runtime
                .service
                .query_summaries_with_context(
                    tab,
                    group,
                    &query,
                    cfg.hide_favorites_in_all,
                    active_app.as_deref(),
                    self.fetch_limit,
                )
                .unwrap_or_default();
            for clip in clip_hits {
                combined.push(RowEntry::Clip(clip));
            }
            self.total_count = self
                .runtime
                .service
                .total_count()
                .unwrap_or(combined.len() as u64);
        }

        self.rows = Rc::from(combined);
        self.multi_selection.retain_in_rows(&self.rows);
        self.selected_item = None;
        self.prepared_preview = None;
        let row_stride = self.effective_row_stride(&cfg);
        self.list_state
            .reset_with_uniform_height(self.rows.len(), px(row_stride));
        if !reset_scroll
            && !self.rows.is_empty()
            && (prev_scroll.item_ix > 0 || f32::from(prev_scroll.offset_in_item) > 0.5)
        {
            let mut clamped_scroll = prev_scroll;
            clamped_scroll.item_ix = clamped_scroll.item_ix.min(self.rows.len() - 1);
            self.list_state.scroll_to(clamped_scroll);
        }
        self.warm_visible_thumbnails();

        if self.rows.is_empty() {
            self.active_index = None;
            self.pointer_hovered_index = None;
            self.context_menu = None;
            self.selected_item = None;
            self.prepared_preview = None;
            self.selected_vault = None;
            self.cached_image = None;
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        } else {
            if let Some(menu) = &self.context_menu
                && menu.row_index >= self.rows.len()
            {
                self.context_menu = None;
            }
            self.active_index =
                resolve_anchored_active_index(&self.rows, self.active_index, anchored_clip_id);
            self.load_preview_entry();
        }
        cx.notify();
    }

    pub(super) fn maybe_load_more(&mut self, cx: &mut Context<'_, Self>) -> bool {
        if self.active_tab != FilterTab::Accounts
            && self.rows.len() >= self.fetch_limit
            && (self.rows.len() as u64) < self.total_count
            && self.fetch_limit < MAX_FETCH_LIMIT
        {
            self.fetch_limit = (self.fetch_limit + INITIAL_FETCH_LIMIT).min(MAX_FETCH_LIMIT);
            self.refresh_items_with_scroll(cx, false);
            true
        } else {
            false
        }
    }

    /// Loads encrypted image thumbnails into the shared runtime cache and precomputes the first
    /// visible `PreparedPreview` entries so rapid pointer sweeps across list rows hit 100% in-memory cache.
    fn warm_visible_thumbnails(&mut self) {
        let mut loaded_thumbs = 0usize;
        let mut loaded_previews = 0usize;
        for row in self.rows.iter() {
            if loaded_thumbs >= WARM_THUMB_BATCH && loaded_previews >= 2 {
                break;
            }
            let RowEntry::Clip(summary) = row else {
                continue;
            };
            if summary.kind == ClipKind::Image && loaded_thumbs < WARM_THUMB_BATCH {
                loaded_thumbs += 1;
                let _ = self.runtime.warm_image_thumb_from_summary(summary);
            }
            if loaded_previews < 2 {
                loaded_previews += 1;
                let valid_cached = self.item_cache.get(&summary.id).is_some_and(|(it, _)| {
                    it.summary.updated_at_ms == summary.updated_at_ms
                        && it.summary.is_pinned == summary.is_pinned
                        && it.summary.pin_order == summary.pin_order
                        && it.summary.group_id == summary.group_id
                        && it.summary.alias == summary.alias
                        && it.summary.ocr_text == summary.ocr_text
                });
                if !valid_cached && let Ok(item) = self.runtime.service.get_item(summary.id) {
                    let prep = PreparedPreview::from_item(&item);
                    if self.item_cache.len() >= 16 {
                        self.item_cache.clear();
                    }
                    self.item_cache.insert(summary.id, (item, prep));
                }
            }
        }
    }

    /// Updates the rendered theme palette smoothly during the 280ms theme cross-fade.
    pub fn set_animated_palette(&mut self, palette: ThemePalette, cx: &mut Context<'_, Self>) {
        self.palette = palette;
        cx.notify();
    }

    /// Releases the currently displayed full-resolution preview image handle and clears multi-selection
    /// when hiding the panel or collapsing to the mini-capsule.
    pub fn release_full_preview_image(&mut self) -> Option<Arc<Image>> {
        self.multi_selection.clear();
        self.cached_image.take().map(|(_, img)| img)
    }

    /// Tier-1 (10s standby) reclamation: drops `item_cache` parsed previews, active preview
    /// state, full-resolution preview image, and text buffers while preserving lightweight list
    /// thumbnails for instant re-open within the 10s–60s window.
    pub fn reclaim_light_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<Arc<Image>> {
        self.item_cache.clear();
        self.item_cache.shrink_to_fit();
        self.prepared_preview = None;
        self.selected_item = None;
        self.selected_vault = None;
        self.row_icon_drag = None;
        self.revealed_sensitive_id = None;
        self.multi_selection.clear();
        self.undo_stack.prune_expired_at(Instant::now());
        sync_readonly_textarea(&self.preview_textarea, "", window, cx);
        if self.content_editing_id.is_none() {
            sync_readonly_textarea(&self.content_input, "", window, cx);
        }
        self.cached_image.take().map(|(_, img)| img)
    }

    /// Tier-2 (60s deep standby) reclamation: runs Tier-1 cleanup and also releases any retained
    /// `Arc<Image>` preview handle so the shell can drop its GPU sprite atlas texture explicitly.
    pub fn reclaim_deep_idle_caches(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<Arc<Image>> {
        let light_img = self.reclaim_light_idle_caches(window, cx);
        self.cached_image.take().map(|(_, img)| img).or(light_img)
    }

    /// Updates localized input placeholders after settings/locale changes without disrupting theme fades.
    pub fn refresh_locale_placeholders(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let placeholder = t!("search.placeholder_slim").to_string();
        self.search_input
            .update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        self.alias_input.update(cx, |s, cx| {
            s.set_placeholder(t!("preview.alias_placeholder").to_string(), window, cx)
        });
        self.group_input.update(cx, |s, cx| {
            s.set_placeholder(t!("groups.create_placeholder").to_string(), window, cx)
        });
        self.content_input.update(cx, |s, cx| {
            s.set_placeholder(t!("editor.placeholder").to_string(), window, cx)
        });
        cx.notify();
    }

    /// Applies the visual slim/dual state driven by the shell's zero-reflow morph animation.
    pub fn apply_slim_mode(
        &mut self,
        target_slim: bool,
        _window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.is_slim = target_slim;
        self.context_menu = None;
        self.runtime.set_compact_mode(target_slim);

        if !target_slim {
            self.load_preview_entry();
        }

        cx.notify();
    }

    /// Requests the shell controller to perform a smooth `328 <-> 680` drawer toggle.
    pub fn toggle_compact(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) {
        self.context_menu = None;
        (self.on_request)(PanelRequest::HoverPreview(None));
        (self.on_request)(PanelRequest::ToggleCompact);
    }

    fn active_preview_index(&self) -> Option<usize> {
        self.active_index
    }

    pub(super) fn switch_filter_tab(&mut self, tab: FilterTab, cx: &mut Context<'_, Self>) {
        if self.active_tab == tab {
            return;
        }
        self.active_tab = tab;
        self.fetch_limit = INITIAL_FETCH_LIMIT;
        self.vault_ui.editor_open = false;
        self.vault_ui.reveal_password = false;
        self.vault_ui.confirm_delete_id = None;
        self.alias_editing_id = None;
        self.group_editing_id = None;
        self.context_menu = None;
        self.active_index = None;
        self.pointer_hovered_index = None;
        self.multi_selection.clear();
        (self.on_request)(PanelRequest::HoverPreview(None));
        self.refresh_items_with_scroll(cx, true);
    }

    /// Computes the logical vertical center coordinate of list row `ix` inside the visual shell.
    pub(crate) fn row_visual_center_y(&self, ix: usize) -> f32 {
        let cfg = self.runtime.snapshot_config();
        let stride = self.effective_row_stride(&cfg);
        let top = self.list_state.logical_scroll_top();
        let delta_rows = (ix as isize - top.item_ix as isize) as f32;
        let rel_y = delta_rows * stride - f32::from(top.offset_in_item);
        let half = stride * 0.5;
        let top_y = (SLIM_LIST_TOP_LOGICAL_Y * cfg.ui_scale_factor()).round();
        let center = top_y + rel_y + half;
        center.clamp(top_y + half, cfg.effective_window_height() - 33.0)
    }

    pub(crate) fn hover_preview_request_for_index(
        &self,
        ix: usize,
        immediate: bool,
    ) -> Option<HoverPreviewRequest> {
        let target = match self.rows.get(ix)? {
            RowEntry::Clip(summary) => HoverPreviewTarget::Clip(summary.id),
            RowEntry::Vault(entry) => HoverPreviewTarget::Vault(entry.id),
        };
        Some(HoverPreviewRequest {
            target,
            row_visual_center_y: self.row_visual_center_y(ix),
            immediate,
        })
    }

    /// Resolves full preview data for the external slim-mode hover popup, reusing `item_cache`
    /// and warmed GPU thumbnail handles so adjacent row scrubs incur zero SQLite or decode overhead.
    pub fn resolve_hover_preview_content(
        &mut self,
        target: HoverPreviewTarget,
    ) -> Option<HoverPreviewContent> {
        match target {
            HoverPreviewTarget::Clip(id) => {
                let summary_hint = self.rows.iter().find_map(|r| match r {
                    RowEntry::Clip(s) if s.id == id => Some(s),
                    _ => None,
                });
                let (item, prepared) = if let Some(cached) =
                    self.item_cache.get(&id).filter(|(it, _)| {
                        summary_hint.is_none_or(|s| {
                            it.summary.updated_at_ms == s.updated_at_ms
                                && it.summary.is_pinned == s.is_pinned
                                && it.summary.pin_order == s.pin_order
                                && it.summary.group_id == s.group_id
                                && it.summary.alias == s.alias
                                && it.summary.ocr_text == s.ocr_text
                        })
                    }) {
                    cached.clone()
                } else {
                    let fetched = self.runtime.service.get_item(id).ok()?;
                    let prep = PreparedPreview::from_item(&fetched);
                    if self.item_cache.len() >= 16 {
                        self.item_cache.clear();
                    }
                    self.item_cache.insert(id, (fetched.clone(), prep.clone()));
                    (fetched, prep)
                };

                let (image, image_orig_dims) = if item.summary.kind == ClipKind::Image {
                    if let Some(cached) = self.runtime.get_or_load_image_thumb(id) {
                        (Some(cached.image), (cached.orig_w, cached.orig_h))
                    } else {
                        (
                            None,
                            (prepared.image_dims.0 as u32, prepared.image_dims.1 as u32),
                        )
                    }
                } else if item.summary.subtype == SmartSubtype::Base64 {
                    (load_data_uri_image(item.full_text.trim()), (0, 0))
                } else {
                    (None, (0, 0))
                };

                Some(HoverPreviewContent::Clip {
                    item: Rc::new(item),
                    prepared: Rc::new(prepared),
                    image,
                    image_orig_dims,
                })
            }
            HoverPreviewTarget::Vault(vid) => self.rows.iter().find_map(|r| match r {
                RowEntry::Vault(entry) if entry.id == vid => {
                    Some(HoverPreviewContent::Vault(Rc::new(entry.clone())))
                }
                _ => None,
            }),
        }
    }

    pub(super) fn load_preview_entry(&mut self) {
        let target = self
            .active_preview_index()
            .and_then(|idx| self.rows.get(idx));
        match target {
            Some(RowEntry::Clip(summary)) => {
                self.selected_vault = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
                let id = summary.id;
                if self.revealed_sensitive_id != Some(id) {
                    self.revealed_sensitive_id = None;
                }
                let image_ready = summary.kind != ClipKind::Image
                    || self
                        .cached_image
                        .as_ref()
                        .is_some_and(|(cached_id, _)| *cached_id == id);
                if self
                    .selected_item
                    .as_ref()
                    .is_some_and(|it| it.summary.id == id)
                    && self
                        .prepared_preview
                        .as_ref()
                        .is_some_and(|p| p.item_id == id)
                    && image_ready
                {
                    return;
                }
                let resolved = if let Some(cached) = self.item_cache.get(&id).filter(|(it, _)| {
                    it.summary.updated_at_ms == summary.updated_at_ms
                        && it.summary.is_pinned == summary.is_pinned
                        && it.summary.pin_order == summary.pin_order
                        && it.summary.group_id == summary.group_id
                        && it.summary.alias == summary.alias
                        && it.summary.ocr_text == summary.ocr_text
                }) {
                    Some(cached.clone())
                } else {
                    self.runtime.service.get_item(id).ok().map(|item| {
                        let prep = PreparedPreview::from_item(&item);
                        if self.item_cache.len() >= 16 {
                            self.item_cache.clear();
                        }
                        self.item_cache.insert(id, (item.clone(), prep.clone()));
                        (item, prep)
                    })
                };
                match resolved {
                    Some((item, mut prep)) => {
                        let same_cached = self
                            .cached_image
                            .as_ref()
                            .is_some_and(|(cached_id, _)| *cached_id == id);
                        if !same_cached {
                            self.cached_image = if item.summary.kind == ClipKind::Image {
                                self.runtime.get_or_load_image_full(id).map(|entry| {
                                    if (prep.image_dims.0 == 0 || prep.image_dims.1 == 0)
                                        && entry.orig_w > 0
                                        && entry.orig_h > 0
                                    {
                                        prep.image_dims =
                                            (u64::from(entry.orig_w), u64::from(entry.orig_h));
                                    }
                                    (id, entry.image)
                                })
                            } else if item.summary.subtype == SmartSubtype::Base64 {
                                load_data_uri_image(item.full_text.trim())
                                    .map(|decoded| (id, decoded))
                            } else {
                                None
                            };
                        }
                        self.selected_item = Some(item);
                        self.prepared_preview = Some(prep);
                    }
                    None => {
                        self.selected_item = None;
                        self.prepared_preview = None;
                        self.cached_image = None;
                    }
                }
            }
            Some(RowEntry::Vault(entry)) => {
                self.selected_item = None;
                self.prepared_preview = None;
                self.cached_image = None;
                if self.selected_vault.as_ref().map(|e| e.id) != Some(entry.id) {
                    self.vault_ui.reveal_password = false;
                    self.vault_ui.confirm_delete_id = None;
                }
                self.selected_vault = Some(entry.clone());
            }
            None => {
                self.selected_item = None;
                self.prepared_preview = None;
                self.selected_vault = None;
                self.vault_ui.reveal_password = false;
                self.vault_ui.confirm_delete_id = None;
                self.cached_image = None;
            }
        }
    }

    pub(super) fn select_index(&mut self, index: usize, cx: &mut Context<'_, Self>) {
        if self.rows.is_empty() {
            return;
        }
        let clamped = index.min(self.rows.len() - 1);
        if self.active_index != Some(clamped)
            || (self.selected_item.is_none() && self.selected_vault.is_none())
        {
            self.active_index = Some(clamped);
            self.alias_editing_id = None;
            self.context_menu = None;
            self.list_state.scroll_to_reveal_item(clamped);
            if self.is_slim {
                let req = self.hover_preview_request_for_index(clamped, true);
                (self.on_request)(PanelRequest::HoverPreview(req));
            } else {
                self.load_preview_entry();
            }
            cx.notify();
        }
    }

    pub(super) fn select_clip_by_id(&mut self, id: ClipItemId, cx: &mut Context<'_, Self>) {
        if let Some(new_idx) = self
            .rows
            .iter()
            .position(|row| matches!(row, RowEntry::Clip(s) if s.id == id))
        {
            self.select_index(new_idx, cx);
        }
    }

    fn current_copied_label(&mut self) -> Option<String> {
        if let Some((label, at)) = &self.copied_feedback {
            if at.elapsed() < Duration::from_millis(1500) {
                return Some(label.clone());
            }
            self.copied_feedback = None;
        }
        None
    }

    pub(super) fn record_copied_feedback(&mut self, key: String, cx: &mut Context<'_, Self>) {
        self.copied_feedback = Some((key, Instant::now()));
        cx.notify();
        self.copied_clear_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1550))
                .await;
            let _ = this.update(cx, |panel, cx| {
                if panel
                    .copied_feedback
                    .as_ref()
                    .is_some_and(|(_, at)| at.elapsed() >= Duration::from_millis(1500))
                {
                    panel.copied_feedback = None;
                    cx.notify();
                }
            });
        }));
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        self.runtime.flush_evicted_gpu_images(Some(window), cx);
        let palette = self.palette.clone();
        let cfg = self.runtime.snapshot_config();
        let drawer_open = self
            .drawer_transition
            .map_or(if self.is_slim { 0.0 } else { 1.0 }, |dt| {
                dt.open.clamp(0.0, 1.0)
            });
        let min_left_list_width = cfg.scaled_left_list_width();
        let drawer_layout = self
            .drawer_transition
            .map(|dt| compute_drawer_layout(dt, min_left_list_width));
        let slim_visual = if self.drawer_transition.is_some() {
            drawer_open < 0.5
        } else {
            self.is_slim
        };
        let is_accounts = self.active_tab == FilterTab::Accounts;

        if !slim_visual
            && !is_accounts
            && self.content_editing_id.is_none()
            && let (Some(item), Some(prep)) = (&self.selected_item, &self.prepared_preview)
            && matches!(item.summary.kind, ClipKind::Text | ClipKind::RichText)
        {
            let text_opt = if cfg.mask_sensitive_preview
                && self.revealed_sensitive_id != Some(item.summary.id)
                && let Some(sens) = prep.semantic.sensitive.as_ref()
            {
                Some(sens.masked_preview.as_str())
            } else {
                match item.summary.subtype {
                    SmartSubtype::Plain => Some(prep.plain_truncated.as_str()),
                    SmartSubtype::Code | SmartSubtype::Json => Some(prep.code_visible.as_str()),
                    _ => None,
                }
            };
            if let Some(text) = text_opt {
                let bounded = clamp_textarea_preview_text(text);
                sync_readonly_textarea(&self.preview_textarea, &bounded, window, cx);
            }
        }

        self.sync_pending_toast(cx);
        let copied_badge = self.current_copied_label();
        let is_paused = self.runtime.is_paused();
        let vault_unlocked = self
            .runtime
            .vault
            .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes);
        if !vault_unlocked
            && (self.vault_ui.editor_open
                || self.selected_vault.is_some()
                || self.rows.iter().any(|r| matches!(r, RowEntry::Vault(_))))
        {
            self.selected_vault = None;
            self.vault_ui.clear_sensitive_editor(window, cx);
            if is_accounts {
                self.rows = Rc::from([]);
                self.total_count = 0;
                self.active_index = None;
            } else {
                let filtered: Vec<RowEntry> = self
                    .rows
                    .iter()
                    .filter(|r| !matches!(r, RowEntry::Vault(_)))
                    .cloned()
                    .collect();
                self.rows = Rc::from(filtered);
                if let Some(idx) = self.active_index
                    && idx >= self.rows.len()
                {
                    self.active_index = self.rows.len().checked_sub(1);
                }
            }
            let row_stride = self.effective_row_stride(&cfg);
            self.list_state
                .reset_with_uniform_height(self.rows.len(), px(row_stride));
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        }

        let show_right = drawer_layout.map_or(!self.is_slim, |l| l.show_right_drawer);
        let show_slim_locked_vault = !show_right && slim_visual && is_accounts && !vault_unlocked;
        let body_px = drawer_layout.map_or(11.0, |l| l.body_px);
        let body_gap = drawer_layout.map_or(if show_right { 10.0 } else { 0.0 }, |l| l.body_gap);
        let extra_chrome_opacity = drawer_layout.map_or(if slim_visual { 0.0 } else { 1.0 }, |l| {
            l.extra_chrome_opacity
        });

        let count_text = if is_accounts {
            t!("vault.count_entries", count = self.total_count).to_string()
        } else {
            t!("search.count_items", count = self.total_count).to_string()
        };

        if show_right
            && (self.selected_item.is_none()
                || self.selected_item.as_ref().is_some_and(|item| {
                    item.summary.kind == ClipKind::Image
                        && !self
                            .cached_image
                            .as_ref()
                            .is_some_and(|(cid, _)| *cid == item.summary.id)
                }))
        {
            self.load_preview_entry();
        }
        self.runtime.flush_evicted_gpu_images(Some(window), cx);

        let cached_image = self.selected_item.as_ref().and_then(|item| {
            self.cached_image
                .as_ref()
                .filter(|(cached_id, _)| *cached_id == item.summary.id)
                .map(|(_, img)| Arc::clone(img))
        });

        let glass = palette.glass_for_config(&cfg);
        let ui_scale = cfg.ui_scale_factor();
        let has_update_badge = self.runtime.update_status().has_actionable_update();
        let search_focused = self
            .search_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let search_empty = self.search_input.read(cx).value().is_empty();

        let shadow_margin = crate::shell::window_shadow_margin();
        let shell_border = 1.5_f32;
        let live_shell_w = self
            .locked_shell_width
            .get()
            .unwrap_or_else(|| f32::from(window.viewport_size().width) - shadow_margin * 2.0);
        let vp_w = live_shell_w - shell_border * 2.0;
        let cfg_slim_inner = cfg.effective_slim_width() - shell_border * 2.0;
        let (slim_inner_w, dual_inner_w) = if let Some(dt) = self.drawer_transition {
            (
                (dt.slim_w - shell_border * 2.0).max(200.0),
                (dt.dual_w - shell_border * 2.0).max(360.0),
            )
        } else if self.is_slim {
            let slim_w = if vp_w >= 200.0 { vp_w } else { cfg_slim_inner };
            (slim_w, cfg.effective_dual_width() - shell_border * 2.0)
        } else {
            let dual_w = if vp_w >= 360.0 {
                vp_w
            } else {
                cfg.effective_dual_width() - shell_border * 2.0
            };
            (cfg.effective_slim_width() - shell_border * 2.0, dual_w)
        };
        let left_list_width = unified_left_list_width(
            slim_inner_w + shell_border * 2.0,
            dual_inner_w + shell_border * 2.0,
            min_left_list_width,
        );
        let right_pane_w = drawer_layout.map_or_else(
            || (dual_inner_w - 22.0 - left_list_width - 10.0).max(200.0),
            |l| l.target_right_w,
        );

        let filter_card_w = if let Some(layout) = drawer_layout {
            layout.left_w
        } else if show_right {
            left_list_width
        } else {
            (slim_inner_w - body_px * 2.0).max(200.0)
        };
        let filter_geom = compute_filter_track_geometry(ui_scale, filter_card_w);
        let active_tab_idx = filter_geom
            .tabs
            .iter()
            .position(|&tab| tab == self.active_tab)
            .unwrap_or(0);
        self.filter_pill.set_target_uniform(
            active_tab_idx,
            filter_geom.slot_w,
            filter_geom.slot_gap,
            filter_geom.pad_x,
            cfg.smooth_collapse_animation,
        );
        if self.active_index != self.last_animated_active_index {
            let prev = self.last_animated_active_index;
            self.last_animated_active_index = self.active_index;
            if prev.is_some() && self.active_index.is_some() {
                self.trigger_selection_bar_pulse(cfg.smooth_collapse_animation);
            }
        }
        if self.group_popover_open != self.last_group_popover_open {
            self.last_group_popover_open = self.group_popover_open;
            if self.group_popover_open {
                let start = if cfg.smooth_collapse_animation {
                    0.25
                } else {
                    1.0
                };
                self.popover_spring =
                    SpringState::new(start, 1.0, SpringConfig::with_damping_ratio(1600.0, 0.86));
            } else {
                self.popover_spring =
                    SpringState::new(0.0, 0.0, SpringConfig::with_damping_ratio(1600.0, 0.86));
            }
        }
        if self.has_active_ui_springs() {
            self.schedule_ui_spring_frame(window, cx);
        }
        let selection_bar_height_bonus = if cfg.smooth_collapse_animation {
            (self.selection_bar_spring.position * 6.0).clamp(-2.0, 8.0)
        } else {
            0.0
        };
        let popover_progress = if cfg.smooth_collapse_animation {
            self.popover_spring.position
        } else {
            1.0
        };

        let mut right_pane = if show_right || show_slim_locked_vault {
            Some(self.build_right_pane(
                RightPaneCtx {
                    vault_unlocked,
                    cfg: &cfg,
                    right_pane_w,
                    cached_image,
                    copied_badge: copied_badge.as_deref(),
                    palette: &palette,
                    glass: &glass,
                },
                window,
                cx,
            ))
        } else {
            None
        };

        let chrome = PanelChromeCtx {
            palette: &palette,
            glass: &glass,
            extra_chrome_opacity,
            slim_visual,
            is_accounts,
            vault_unlocked,
            is_paused,
            mask_sensitive: cfg.mask_sensitive_preview,
            has_update_badge,
            search_focused,
            search_empty,
            ui_scale,
            selection_bar_height_bonus,
            filter_geom,
        };

        let top_bar = self.render_top_bar(&chrome, cx);
        let filter_strip = self.render_filter_strip(&chrome, count_text, cx);
        let update_banner = self.render_update_banner(slim_visual, &palette, &glass);
        let list_body = if show_slim_locked_vault {
            right_pane
                .take()
                .unwrap_or_else(|| div().into_any_element())
        } else {
            self.render_history_list(&chrome, cx)
        };
        let footer_bar = self.render_footer_bar(&chrome, cx);
        let toast_banner = self.render_toast_banner(&palette, &glass, cx);
        let context_overlay =
            self.render_context_menu_overlay(slim_visual, &palette, &glass, window, cx);
        let group_popover_overlay =
            self.render_group_popover_overlay(slim_visual, popover_progress, &palette, &glass, cx);

        let row_drag_listener = {
            let weak_move = cx.weak_entity();
            let weak_up = cx.weak_entity();
            canvas(
                |_, _, _| (),
                move |_, _, window, _| {
                    let weak_move = weak_move.clone();
                    window.on_mouse_event(move |ev: &MouseMoveEvent, phase, window, cx| {
                        if !phase.capture() {
                            return;
                        }
                        let _ = weak_move.update(cx, |this, cx| {
                            if this.row_icon_drag.is_some() {
                                this.handle_row_icon_drag_move(ev, window, cx);
                            }
                        });
                    });
                    let weak_up = weak_up.clone();
                    window.on_mouse_event(move |ev: &MouseUpEvent, phase, window, cx| {
                        if !phase.capture() || ev.button != MouseButton::Left {
                            return;
                        }
                        let _ = weak_up.update(cx, |this, cx| {
                            if this.row_icon_drag.is_some() {
                                this.handle_row_icon_drag_end(ev, window, cx);
                            }
                        });
                    });
                },
            )
            .absolute()
            .size(px(0.0))
        };

        div()
            .id("clipboardx-history-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_capture_key_down))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    if this.is_search_focused(window, cx) {
                        this.focus_panel_host(window, cx);
                        cx.notify();
                    }
                }),
            )
            .relative()
            .size_full()
            .font_family(ui_font_family())
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(row_drag_listener)
            .child(top_bar)
            .child(filter_strip)
            .when_some(update_banner, |el, banner| el.child(banner))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .pb(px(6.0))
                    .px(px(body_px))
                    .flex()
                    .gap(px(body_gap))
                    .child(
                        div()
                            .when_some(drawer_layout, |el, layout| {
                                el.w(px(layout.left_w)).flex_shrink_0()
                            })
                            .when(drawer_layout.is_none() && show_right, |el| {
                                el.w(px(left_list_width)).flex_shrink_0()
                            })
                            .when(drawer_layout.is_none() && !show_right, |el| {
                                el.flex_1().min_w_0()
                            })
                            .h_full()
                            .when(!show_slim_locked_vault, |el| {
                                el.rounded(px(LayoutSpec::ISLAND_RADIUS))
                                    .bg(crate::theme::lerp_hsla(
                                        glass.island_compact_bg,
                                        glass.island_left_bg,
                                        drawer_open,
                                    ))
                                    .border_1()
                                    .border_color(crate::theme::lerp_hsla(
                                        glass.island_compact_border,
                                        glass.island_left_border,
                                        drawer_open,
                                    ))
                                    .p(px(7.0))
                            })
                            .overflow_hidden()
                            .child(list_body),
                    )
                    .when(show_right, |el| {
                        if let Some(layout) = drawer_layout {
                            el.child(
                                div()
                                    .w(px(layout.right_viewport_w))
                                    .flex_shrink_0()
                                    .h_full()
                                    .overflow_hidden()
                                    .when_some(right_pane, |d, pane| {
                                        d.child(
                                            div()
                                                .relative()
                                                .left(px(layout.right_slide_x))
                                                .w(px(layout.target_right_w))
                                                .h_full()
                                                .flex_shrink_0()
                                                .opacity(layout.right_opacity)
                                                .child(pane),
                                        )
                                    }),
                            )
                        } else {
                            el.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .h_full()
                                    .when_some(right_pane, |d, pane| d.child(pane)),
                            )
                        }
                    }),
            )
            .child(footer_bar)
            .when_some(toast_banner, |el, banner| el.child(banner))
            .when_some(group_popover_overlay, |el, overlay| el.child(overlay))
            .when_some(context_overlay, |el, overlay| el.child(overlay))
    }
}

pub(crate) fn load_data_uri_image(raw: &str) -> Option<Arc<Image>> {
    let (mime_sub, b64) = parse_data_image_uri(raw)?;
    let bytes = decode_base64_bytes(b64)?;
    let fmt = match mime_sub {
        "png" => ImageFormat::Png,
        "jpeg" | "jpg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "gif" => ImageFormat::Gif,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(fmt, bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hover_state_stays_pinned_on_last_hovered_row_when_pointer_leaves() {
        let (active, ptr) = (None, None);
        let (active, ptr) = next_hover_state(active, ptr, 2, true);
        assert_eq!((active, ptr), (Some(2), Some(2)));
        let (active, ptr) = next_hover_state(active, ptr, 2, false);
        assert_eq!((active, ptr), (Some(2), None));
        let (active, ptr) = next_hover_state(active, ptr, 4, true);
        assert_eq!((active, ptr), (Some(4), Some(4)));
        let (active, ptr) = next_hover_state(active, ptr, 2, false);
        assert_eq!((active, ptr), (Some(4), Some(4)));
        let (active, ptr) = next_hover_state(active, ptr, 4, false);
        assert_eq!((active, ptr), (Some(4), None));
    }

    #[test]
    fn anchored_active_index_tracks_clip_id_across_move_to_top_reorder() {
        let make_row = |id: i64| {
            RowEntry::Clip(ClipSummary {
                id: ClipItemId(id),
                content_hash: format!("h-{id}"),
                kind: ClipKind::Text,
                subtype: SmartSubtype::Plain,
                detected_lang: None,
                preview_text: format!("clip-{id}"),
                alias: String::new(),
                ocr_text: String::new(),
                thumb_ref: None,
                source_app_name: None,
                is_pinned: false,
                pin_order: None,
                group_id: None,
                use_count: 1,
                byte_size: 6,
                meta_json: String::new(),
                created_at_ms: 0,
                updated_at_ms: 0,
                match_snippet: None,
            })
        };
        // After `move_to_top_on_use`, ClipItemId(42) moved from row 2 to row 0.
        let reordered = vec![make_row(42), make_row(10), make_row(11)];
        assert_eq!(
            resolve_anchored_active_index(&reordered, Some(2), Some(ClipItemId(42))),
            Some(0)
        );
        // When anchored item was deleted, falls back cleanly to clamped previous index.
        assert_eq!(
            resolve_anchored_active_index(&reordered, Some(5), Some(ClipItemId(999))),
            Some(2)
        );
        assert_eq!(resolve_anchored_active_index(&[], Some(0), None), None);
    }

    #[test]
    fn fluid_drawer_layout_matches_exact_slim_and_dual_endpoints_without_overflow() {
        let min_left_list_w = LayoutSpec::LEFT_LIST_WIDTH;
        let slim_w = LayoutSpec::WINDOW_SLIM_WIDTH;
        let dual_w = LayoutSpec::WINDOW_DUAL_WIDTH;
        let expected_unified_left = unified_left_list_width(slim_w, dual_w, min_left_list_w);
        assert_eq!(expected_unified_left, (slim_w - 25.0).floor());

        let at_slim = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 0.0,
                current_w: slim_w,
                slim_w,
                dual_w,
            },
            min_left_list_w,
        );
        assert!(!at_slim.show_right_drawer);
        assert_eq!(at_slim.body_px, 11.0);
        assert_eq!(at_slim.body_gap, 0.0);
        assert_eq!(at_slim.left_w, expected_unified_left);
        assert_eq!(at_slim.right_viewport_w, 0.0);
        assert_eq!(at_slim.extra_chrome_opacity, 0.0);

        let mid_w = (slim_w + dual_w) * 0.5;
        let at_mid = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 0.5,
                current_w: mid_w,
                slim_w,
                dual_w,
            },
            min_left_list_w,
        );
        assert!(at_mid.show_right_drawer);
        assert_eq!(at_mid.left_w, expected_unified_left);
        assert!(at_mid.right_opacity > 0.0 && at_mid.right_opacity < 1.0);
        let used =
            3.0 + at_mid.body_px * 2.0 + at_mid.left_w + at_mid.body_gap + at_mid.right_viewport_w;
        assert!((used - mid_w).abs() < 0.01);

        let at_dual = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 1.0,
                current_w: dual_w,
                slim_w,
                dual_w,
            },
            min_left_list_w,
        );
        assert!(at_dual.show_right_drawer);
        assert_eq!(at_dual.body_px, 11.0);
        assert_eq!(at_dual.body_gap, 10.0);
        assert_eq!(at_dual.left_w, expected_unified_left);
        assert_eq!(at_dual.right_viewport_w, at_dual.target_right_w);
        assert_eq!(
            at_dual.target_right_w,
            dual_w - 3.0 - 22.0 - expected_unified_left - 10.0
        );
        assert_eq!(at_dual.right_opacity, 1.0);
        assert_eq!(at_dual.right_slide_x, 0.0);
        assert_eq!(at_dual.extra_chrome_opacity, 1.0);

        let wide_slim = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 0.5,
                current_w: 580.0,
                slim_w: 600.0,
                dual_w: 560.0,
            },
            min_left_list_w,
        );
        let wide_used = wide_slim.body_px * 2.0
            + wide_slim.left_w
            + wide_slim.body_gap
            + wide_slim.right_viewport_w;
        assert!(wide_used <= 580.01);
    }

    #[test]
    fn native_drag_flight_guard_blocks_reentrant_drag_and_releases_on_drop() {
        let flag = Arc::new(AtomicBool::new(false));
        let first = NativeDragFlightGuard::try_acquire(&flag);
        assert!(first.is_some());
        assert!(flag.load(Ordering::Acquire));
        assert!(NativeDragFlightGuard::try_acquire(&flag).is_none());
        drop(first);
        assert!(!flag.load(Ordering::Acquire));
        assert!(NativeDragFlightGuard::try_acquire(&flag).is_some());
    }

    #[test]
    fn mercury_selection_bar_and_popover_bounce_springs_converge_cleanly() {
        // 1. Mercury selection bar pulse: h = 22 -> ~28 -> 22 and settles at rest (0 idle CPU).
        let mut bar = SpringState::new(0.0, 0.0, SpringConfig::snappy_reveal());
        bar.velocity = 46.0;
        let mut peak_bonus = 0.0_f32;
        for _ in 0..160 {
            bar.step(1.0 / 120.0);
            peak_bonus = peak_bonus.max(bar.position * 6.0);
            if bar.is_settled() {
                break;
            }
        }
        assert!(
            (4.5..=7.5).contains(&peak_bonus),
            "expected mercury pulse peak near +6px (22->28), got {peak_bonus}"
        );
        assert!(bar.is_settled());
        assert!(bar.position.abs() < 1e-3);

        // 2. Group popover bounce: floats upward with gentle overshoot and settles at 1.0.
        let mut pop = SpringState::new(0.0, 1.0, SpringConfig::popover_bounce());
        let mut max_pos = 0.0_f32;
        for _ in 0..180 {
            pop.step(1.0 / 120.0);
            max_pos = max_pos.max(pop.position);
            if pop.is_settled() {
                break;
            }
        }
        assert!(
            max_pos > 1.01 && max_pos < 1.15,
            "expected popover_bounce gentle overshoot, got {max_pos}"
        );
        assert!(pop.is_settled());
        assert!((pop.position - 1.0).abs() < 1e-3);
    }

    #[test]
    fn filter_track_displays_all_eight_tabs_and_aligns_with_card_in_slim_and_dual() {
        for live_w in [317.0_f32, 339.0, 420.0, 520.0] {
            let card_w = live_w - 22.0;
            let geom = compute_filter_track_geometry(1.0, card_w);
            assert_eq!(geom.tabs.len(), 8);
            assert_eq!(geom.tabs, FilterTab::ALL_FULL);
            assert!(
                (geom.track_w - card_w).abs() < 0.01,
                "filter track {}px must match card width {}px (live_w={live_w})",
                geom.track_w,
                card_w
            );
            let content_w = geom.pad_x * 2.0
                + geom.slot_w * (geom.tabs.len() as f32)
                + geom.slot_gap * ((geom.tabs.len() - 1) as f32);
            assert!(
                (content_w + 2.0 - geom.track_w).abs() < 0.01,
                "8 tabs {content_w}px + 2px border must exactly fill track {}px",
                geom.track_w
            );
        }

        // In dual mode at default dimensions, the left list card width equals the slim card width
        // so all 8 tabs stay rock-steady and pixel-aligned to the left card throughout transitions.
        let slim_card_w = 342.0_f32 - 3.0 - 22.0;
        let dual_left_w = unified_left_list_width(342.0, 716.0, 260.0);
        let slim_geom = compute_filter_track_geometry(1.0, slim_card_w);
        let dual_geom = compute_filter_track_geometry(1.0, dual_left_w);
        assert_eq!(slim_geom.track_w, dual_geom.track_w);
        assert_eq!(slim_geom.slot_w, dual_geom.slot_w);
    }
}
