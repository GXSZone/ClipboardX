//! Primary clipboard history and password-isolated account-vault panel state,
//! drawer transition metrics, lifecycle controls, test hooks, and root `Render`.

mod actions;
mod batch_actions;
mod chrome;
mod dialogs;
mod drag_paste;
mod list_view;
mod overlays;
pub mod preview;
mod preview_loader;
mod right_pane;
mod undo;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use cbx_model::{
    ClipItem, ClipItemId, ClipKind, ClipRowMeta, FilterTab, Group, GroupId, SmartSubtype,
    VaultEntryId, VaultRowMeta,
};
use cbx_platform_bundle::is_native_drag_active;
use cbx_ui_primitives::{
    ThemePalette, allows_search_focus, lerp_f32, sync_component_theme, sync_readonly_textarea,
    ui_font_family,
};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::prelude::*;
use gpui_kit::{
    App, Context, Entity, FocusHandle, Focusable, Image, ListAlignment, ListState, MouseButton,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Render, Subscription, Task, Window, canvas, div,
    px,
};
use zeroize::Zeroizing;

use crate::focus_driver::{focus_raw_handle, focus_text_input};
use crate::history::chrome::PanelChromeCtx;
use crate::history::drag_paste::MultiSelection;
use crate::history::preview::{PreparedPreview, clamp_textarea_preview_text};
use crate::history::undo::DeletedClipUndoStack;
use crate::runtime::AppRuntime;
use crate::vault::VaultUiState;
pub use crate::view_types::{HoverPreviewRequest, HoverPreviewTarget, PanelRequest};

pub(crate) use self::overlays::{ContextMenuAction, ContextMenuState, TextCleanTransform};

pub(super) const WARM_THUMB_BATCH: usize = 2;
pub(super) const TAB_HOVER_DWELL_MS: u64 = 55;
pub(super) const SLIM_LIST_TOP_LOGICAL_Y: f32 = 70.0;
pub(super) const INITIAL_FETCH_LIMIT: usize = 120;
pub(super) const MAX_FETCH_LIMIT: usize = 2400;
pub(super) const SEARCH_DEBOUNCE_MS: u64 = 60;

/// Resolved preview payload rendered inside the external slim-mode hover popup window.
#[derive(Clone)]
pub enum HoverPreviewContent {
    Clip {
        item: Rc<ClipItem>,
        prepared: Rc<PreparedPreview>,
        image: Option<Arc<Image>>,
        image_orig_dims: (u32, u32),
    },
    Vault(Rc<VaultRowMeta>),
}

#[derive(Debug, Clone)]
pub(super) enum RowEntry {
    Clip(ClipRowMeta),
    Vault(VaultRowMeta),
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

/// RAII re-entrancy guard ensuring at most one modal OS native drag loop is active at a time.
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
///   `active_index` pinned on the last hovered row so the single selection highlight stays put.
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

fn compute_drawer_layout(dt: DrawerTransitionVisual, left_list_width: f32) -> DrawerLayoutMetrics {
    let open = dt.open.clamp(0.0, 1.0);
    let body_px = lerp_f32(8.0, 10.0, open);
    let body_gap = lerp_f32(0.0, 10.0, open);
    let slim_inner_w = (dt.slim_w - 16.0).max(120.0);
    let avail_w = (dt.current_w - body_px * 2.0).max(120.0);
    let left_w = lerp_f32(slim_inner_w, left_list_width, open).min(avail_w);
    let right_viewport_w = (avail_w - left_w - body_gap).max(0.0);
    let target_right_w = (dt.dual_w - 20.0 - left_list_width - 10.0).max(160.0);
    let right_opacity = ((open - 0.10) / 0.72).clamp(0.0, 1.0);
    let right_slide_x = (1.0 - open) * 14.0;
    let extra_chrome_opacity = ((open - 0.35) / 0.55).clamp(0.0, 1.0);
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

/// Primary clipboard and account-vault panel rendering both the dual-pane layout
/// and the slim single-column mode with VSync-driven collapse animation,
/// unified hover-sticky highlight, hover-to-switch tabs, instant image preview,
/// multi-select batch actions, in-memory delete undo, and context menus.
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

    pub(super) palette: ThemePalette,
    pub(super) is_slim: bool,
    pub(super) drawer_transition: Option<DrawerTransitionVisual>,
    pub(super) window_pinned: bool,

    pub(super) active_tab: FilterTab,
    pub(super) hover_tab_task: Option<Task<()>>,
    pub(super) active_group: Option<GroupId>,
    pub(super) groups: Vec<Group>,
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
    pub(super) selected_vault: Option<VaultRowMeta>,
    pub(super) revealed_vault_secret: Option<(VaultEntryId, Zeroizing<String>)>,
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
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&palette, Some(window), cx);

        let is_slim = cfg.is_compact_mode;

        let focus_handle = cx.focus_handle();
        let search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(if is_slim {
                crate::t!("search.placeholder_slim").to_string()
            } else {
                crate::t!("search.placeholder").to_string()
            })
        });
        let alias_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::t!("preview.alias_placeholder").to_string())
        });
        let group_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::t!("groups.create_placeholder").to_string())
        });
        let content_input = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(crate::t!("editor.placeholder").to_string())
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

        let alias_sub = cx.subscribe_in(&alias_input, window, |this, state, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing() {
                this.commit_alias_edit(window, cx);
            }
        });

        let group_sub = cx.subscribe_in(&group_input, window, |this, state, ev, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) && !state.read(cx).is_composing() {
                this.commit_group_create(window, cx);
            }
        });

        if allows_search_focus() {
            focus_text_input(&search_input, None, window, cx);
        } else {
            focus_raw_handle(&focus_handle, window, cx);
        }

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
            list_state: ListState::new(0, ListAlignment::Top, px(240.0))
                .with_uniform_item_height(px(cfg.scaled_list_row_stride())),
            palette,
            is_slim,
            drawer_transition: None,
            window_pinned: false,
            active_tab: FilterTab::All,
            hover_tab_task: None,
            active_group: None,
            groups: Vec::new(),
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
            revealed_vault_secret: None,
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
    pub fn is_blur_exempt(&self, cx: &App) -> bool {
        self.is_editing_inline_form()
            || self.has_active_ime_composition(cx)
            || self.is_dragging_clip()
            || self.runtime.has_active_modal_dialog()
    }

    /// Closes transient overlay popovers, clears multi-selection, and zeroizes any revealed vault secret
    /// when the panel loses focus or hides.
    pub fn dismiss_transient_popovers(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let had = self.group_popover_open
            || self.context_menu.is_some()
            || !self.multi_selection.is_empty()
            || self.revealed_vault_secret.is_some();
        self.group_popover_open = false;
        self.context_menu = None;
        self.multi_selection.clear();
        self.revealed_vault_secret = None;
        self.vault_ui.reveal_password = false;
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

    /// Focuses the top search bar so typing immediately filters history upon panel summon.
    pub fn focus_search(&self, window: &mut Window, cx: &mut App) {
        if !allows_search_focus() {
            focus_raw_handle(&self.focus_handle, window, cx);
            return;
        }
        focus_text_input(&self.search_input, None, window, cx);
    }

    /// Moves keyboard focus to the panel root while a summon hotkey is held down so key auto-repeat
    /// cannot leak characters into the search input.
    pub fn focus_panel_host(&self, window: &mut Window, cx: &mut App) {
        focus_raw_handle(&self.focus_handle, window, cx);
    }

    /// Restores focus to the search input once the summon hotkey is physically released.
    pub fn focus_search_if_unlocked(&self, window: &mut Window, cx: &mut Context<'_, Self>) {
        if !self.is_subform_focused(window, cx) {
            focus_text_input(&self.search_input, None, window, cx);
        }
    }

    /// Updates the rendered theme palette smoothly during the theme cross-fade.
    pub fn set_animated_palette(&mut self, palette: ThemePalette, cx: &mut Context<'_, Self>) {
        self.palette = palette;
        cx.notify();
    }

    /// Updates localized input placeholders after settings/locale changes without disrupting theme fades.
    pub fn refresh_locale_placeholders(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let placeholder = if self.is_slim {
            crate::t!("search.placeholder_slim").to_string()
        } else {
            crate::t!("search.placeholder").to_string()
        };
        self.search_input
            .update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
        self.alias_input.update(cx, |s, cx| {
            s.set_placeholder(
                crate::t!("preview.alias_placeholder").to_string(),
                window,
                cx,
            )
        });
        self.group_input.update(cx, |s, cx| {
            s.set_placeholder(
                crate::t!("groups.create_placeholder").to_string(),
                window,
                cx,
            )
        });
        self.content_input.update(cx, |s, cx| {
            s.set_placeholder(crate::t!("editor.placeholder").to_string(), window, cx)
        });
        cx.notify();
    }

    /// Applies the visual slim/dual state driven by the shell's zero-reflow morph animation.
    pub fn apply_slim_mode(
        &mut self,
        target_slim: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.is_slim = target_slim;
        self.context_menu = None;
        self.runtime.set_compact_mode(target_slim);

        if target_slim && !FilterTab::ALL_SLIM.contains(&self.active_tab) {
            self.active_tab = FilterTab::All;
            self.refresh_items(cx);
        } else if !target_slim {
            self.load_preview_entry();
        }

        let placeholder = if target_slim {
            crate::t!("search.placeholder_slim").to_string()
        } else {
            crate::t!("search.placeholder").to_string()
        };
        self.search_input.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx);
        });
        cx.notify();
    }

    /// Requests the shell controller to perform a smooth slim <-> dual drawer toggle.
    pub fn toggle_compact(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) {
        self.context_menu = None;
        (self.on_request)(PanelRequest::HoverPreview(None));
        (self.on_request)(PanelRequest::ToggleCompact);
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
        let left_list_width = cfg.scaled_left_list_width();
        let drawer_layout = self
            .drawer_transition
            .map(|dt| compute_drawer_layout(dt, left_list_width));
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
        let vault_unlocked = self.runtime.render_snapshot().vault_unlocked;
        if !vault_unlocked
            && (self.vault_ui.editor_open
                || self.selected_vault.is_some()
                || self.revealed_vault_secret.is_some()
                || self.rows.iter().any(|r| matches!(r, RowEntry::Vault(_))))
        {
            self.selected_vault = None;
            self.revealed_vault_secret = None;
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
            self.list_state
                .reset_with_uniform_height(self.rows.len(), px(cfg.scaled_list_row_stride()));
            if self.is_slim {
                (self.on_request)(PanelRequest::HoverPreview(None));
            }
        }

        let show_right = drawer_layout.map_or(!self.is_slim, |l| l.show_right_drawer);
        let show_slim_locked_vault = !show_right && slim_visual && is_accounts && !vault_unlocked;
        let body_px = drawer_layout.map_or(if slim_visual { 8.0 } else { 10.0 }, |l| l.body_px);
        let body_gap = drawer_layout.map_or(if show_right { 10.0 } else { 0.0 }, |l| l.body_gap);
        let extra_chrome_opacity = drawer_layout.map_or(if slim_visual { 0.0 } else { 1.0 }, |l| {
            l.extra_chrome_opacity
        });

        let count_text = if is_accounts {
            crate::t!("vault.count_entries", count = self.total_count).to_string()
        } else {
            crate::t!("search.count_items", count = self.total_count).to_string()
        };

        if show_right
            && (self.selected_item.is_none()
                || self.selected_item.as_ref().is_some_and(|item| {
                    item.summary.kind == ClipKind::Image
                        && self
                            .cached_image
                            .as_ref()
                            .is_none_or(|(cid, _)| *cid != item.summary.id)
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

        let ui_scale = cfg.ui_scale_factor();
        let has_update_badge = self.runtime.update_status().has_actionable_update();

        let mut right_pane = if show_right || show_slim_locked_vault {
            Some(self.build_right_pane(
                vault_unlocked,
                &cfg,
                cached_image,
                copied_badge.as_deref(),
                &palette,
                cx,
            ))
        } else {
            None
        };

        let chrome = PanelChromeCtx {
            palette: &palette,
            drawer_open,
            extra_chrome_opacity,
            slim_visual,
            is_accounts,
            vault_unlocked,
            is_paused,
            mask_sensitive: cfg.mask_sensitive_preview,
            has_update_badge,
            ui_scale,
        };

        let top_bar = self.render_top_bar(&chrome, cx);
        let filter_strip = self.render_filter_strip(&chrome, count_text, cx);
        let update_banner = self.render_update_banner(slim_visual, &palette);
        let list_body = if show_slim_locked_vault {
            right_pane
                .take()
                .unwrap_or_else(|| div().into_any_element())
        } else {
            self.render_history_list(&chrome, cx)
        };
        let footer_bar = self.render_footer_bar(&chrome, cx);
        let toast_banner = self.render_toast_banner(&palette, cx);
        let context_overlay = self.render_context_menu_overlay(slim_visual, &palette, cx);
        let group_popover_overlay = self.render_group_popover_overlay(slim_visual, &palette, cx);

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
                                    .overflow_hidden()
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
    fn fluid_drawer_layout_matches_exact_slim_and_dual_endpoints_without_overflow() {
        let left_list_w = 246.0;
        let slim_w = 328.0;
        let dual_w = 680.0;

        let at_slim = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 0.0,
                current_w: slim_w,
                slim_w,
                dual_w,
            },
            left_list_w,
        );
        assert!(!at_slim.show_right_drawer);
        assert_eq!(at_slim.body_px, 8.0);
        assert_eq!(at_slim.body_gap, 0.0);
        assert_eq!(at_slim.left_w, slim_w - 16.0);
        assert_eq!(at_slim.right_viewport_w, 0.0);
        assert_eq!(at_slim.extra_chrome_opacity, 0.0);

        let mid_w = 504.0;
        let at_mid = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 0.5,
                current_w: mid_w,
                slim_w,
                dual_w,
            },
            left_list_w,
        );
        assert!(at_mid.show_right_drawer);
        assert!(at_mid.right_opacity > 0.0 && at_mid.right_opacity < 1.0);
        let used = at_mid.body_px * 2.0 + at_mid.left_w + at_mid.body_gap + at_mid.right_viewport_w;
        assert!((used - mid_w).abs() < 0.01);

        let at_dual = compute_drawer_layout(
            DrawerTransitionVisual {
                open: 1.0,
                current_w: dual_w,
                slim_w,
                dual_w,
            },
            left_list_w,
        );
        assert!(at_dual.show_right_drawer);
        assert_eq!(at_dual.body_px, 10.0);
        assert_eq!(at_dual.body_gap, 10.0);
        assert_eq!(at_dual.left_w, left_list_w);
        assert_eq!(at_dual.right_viewport_w, at_dual.target_right_w);
        assert_eq!(at_dual.right_opacity, 1.0);
        assert_eq!(at_dual.right_slide_x, 0.0);
        assert_eq!(at_dual.extra_chrome_opacity, 1.0);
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
}
