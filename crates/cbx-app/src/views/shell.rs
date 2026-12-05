//! Root GPUI view orchestrating the Liquid Glass floating shell, search bar, 8-Tab filter track,
//! virtualized clipboard list, preview island, settings view, and confirmation modals.

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use cbx_engine::QuerySpec;
use cbx_model::{
    AppConfig, ClipItemId, ClipKind, ClipRowMeta, ColdClipDetail, FilterTab, HotkeyEventKind,
    PasteActionMode, SettingsTab, TrayEvent, TrayMenuAction,
};
use cbx_shell_fsm::{
    ActiveOverlay, ExpandReason, PanelLayoutMode, ShellEffect, ShellEvent, ShellFsm, ShellState,
};
use cbx_ui_primitives::{
    AppIcon, GlassTokens, GlassTokensCache, UiScale, close_circle_button, render_brand_mark,
    render_icon, secondary_pill_button, theme_signature_for_config, ui_font_family, ui_weight_bold,
    with_alpha,
};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, BoxShadow, Context, Entity, FontWeight, ImageSource, IntoElement,
    KeyDownEvent, MouseButton, ObjectFit, Render, SharedString, StyledImage, Subscription,
    UniformListScrollHandle, Window, div, img, point, px, uniform_list,
};

use crate::focus_driver::FocusDriver;
use crate::i18n::CopyBook;
use crate::image_registry::GpuImageRegistry;
use crate::runtime::{AppRuntime, UiSignal};
use crate::views::overlays::render_quick_clear_confirm_modal;
use crate::views::preview_pane::{PreviewActions, PreviewPaneParams, render_preview_pane};
use crate::views::settings_view::{ConfigMutator, SettingsViewParams, render_settings_view};

#[derive(Clone, Copy)]
struct PaintCtx<'a> {
    glass: &'a GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
}

/// Initial view state requested when the host recreates the main GPUI window on demand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialPanelAction {
    Normal,
    OpenSettings,
    QuickClearConfirm,
}

/// Root desktop application entity driven purely by snapshots, FSM transitions, and OS events.
pub struct ClipboardXApp {
    runtime: Rc<AppRuntime>,
    on_window_destroyed: Rc<dyn Fn(&mut App)>,
    fsm: ShellFsm,
    focus: FocusDriver,
    glass_cache: GlassTokensCache,
    images: GpuImageRegistry,
    search_input: Entity<InputState>,
    _search_sub: Subscription,
    list_scroll: UniformListScrollHandle,
    active_tab: FilterTab,
    search_query: String,
    selected_id: Option<ClipItemId>,
    selected_detail: Option<ColdClipDetail>,
    settings_tab: SettingsTab,
    status_banner: Option<String>,
    window_configured: bool,
    dirty_while_hidden: bool,
    eviction_gen: u64,
    in_flight_blobs: HashSet<(String, bool)>,
}

impl ClipboardXApp {
    pub fn new(
        runtime: Rc<AppRuntime>,
        initial_action: InitialPanelAction,
        on_window_destroyed: Rc<dyn Fn(&mut App)>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let initial_cfg = runtime.snapshot().config.clone();
        let copy = CopyBook(initial_cfg.locale);
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(copy.search_placeholder()));

        let search_sub = cx.subscribe(&search_input, |this, input, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let text = input.read(cx).value().to_string();
                this.search_query = text;
                this.dispatch_query();
                cx.notify();
            }
        });

        let focus = FocusDriver::new(cx);
        let initial_mode = match initial_action {
            InitialPanelAction::OpenSettings => PanelLayoutMode::Settings,
            InitialPanelAction::Normal | InitialPanelAction::QuickClearConfirm => {
                if initial_cfg.is_compact_mode {
                    PanelLayoutMode::SlimSingleColumn
                } else {
                    PanelLayoutMode::DualPane
                }
            }
        };
        let initial_overlay = match initial_action {
            InitialPanelAction::QuickClearConfirm => Some(ActiveOverlay::ConfirmQuickClear),
            InitialPanelAction::Normal | InitialPanelAction::OpenSettings => None,
        };
        let fsm = ShellFsm::new(ShellState::Panel {
            mode: initial_mode,
            expand_reason: ExpandReason::Hotkey,
            locked: false,
            overlay: initial_overlay,
        });

        let mut app = Self {
            runtime,
            on_window_destroyed,
            fsm,
            focus,
            glass_cache: GlassTokensCache::new(),
            images: GpuImageRegistry::new(),
            search_input,
            _search_sub: search_sub,
            list_scroll: UniformListScrollHandle::new(),
            active_tab: FilterTab::All,
            search_query: String::new(),
            selected_id: None,
            selected_detail: None,
            settings_tab: SettingsTab::General,
            status_banner: None,
            window_configured: false,
            dirty_while_hidden: false,
            eviction_gen: 0,
            in_flight_blobs: HashSet::new(),
        };
        app.prefetch_visible_snapshot_assets();
        app
    }

    fn is_panel_visible(&self) -> bool {
        !matches!(self.fsm.state(), ShellState::Hidden | ShellState::Capsule)
    }

    fn prefetch_visible_snapshot_assets(&mut self) {
        let snap = self.runtime.snapshot();
        if self.selected_id.is_none()
            && let Some(first) = snap.rows.first()
        {
            self.select_item(first.id);
        }
        for row in snap.rows.iter().take(24) {
            if let Some(hash) = row.thumb_hash {
                let hex = hash.to_hex();
                if self.images.get_thumb(&hex).is_none()
                    && self.in_flight_blobs.insert((hex.clone(), true))
                {
                    self.runtime.request_blob(hex, true);
                }
            }
        }
    }

    fn schedule_eviction_chain(
        &mut self,
        deadline: std::time::Instant,
        eviction_gen: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let wait = deadline.saturating_duration_since(std::time::Instant::now());
        cx.spawn_in(window, async move |weak, cx| {
            cx.background_executor().timer(wait).await;
            let _ = weak.update_in(cx, |this, win, cx| {
                if this.eviction_gen != eviction_gen || this.is_panel_visible() {
                    return;
                }
                let next_deadline = this
                    .images
                    .run_due_evictions(std::time::Instant::now(), win);
                this.runtime.trim_idle_memory();
                if let Some(next) = next_deadline {
                    this.schedule_eviction_chain(next, eviction_gen, win, cx);
                }
            });
        })
        .detach();
    }

    fn dispatch_query(&self) {
        let cfg = self.runtime.snapshot().config.clone();
        self.runtime.set_query(QuerySpec {
            tab: self.active_tab,
            group_id: None,
            text: self.search_query.clone(),
            hide_favorites_in_all: cfg.hide_favorites_in_all,
        });
    }

    fn select_item(&mut self, id: ClipItemId) {
        if self.selected_id == Some(id) {
            return;
        }
        self.selected_id = Some(id);
        self.selected_detail = None;
        self.runtime.request_detail(id);
    }

    fn apply_fsm_event(
        &mut self,
        event: ShellEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let was_visible = self.is_panel_visible();
        let effects = self.fsm.handle(event);
        self.execute_fsm_effects(effects, was_visible, window, cx);
    }

    fn execute_fsm_effects(
        &mut self,
        effects: Vec<ShellEffect>,
        was_visible: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        for effect in effects {
            match effect {
                ShellEffect::ShowPanel(_) => {
                    // Only capture external foreground when expanding from Hidden/Capsule;
                    // layout/settings switches inside an already-visible panel must never
                    // overwrite `last_foreground` with our own window.
                    if !was_visible {
                        self.runtime.capture_external_foreground();
                    }
                    self.eviction_gen = self.eviction_gen.wrapping_add(1);
                    self.images.mark_visible();
                    if self.dirty_while_hidden {
                        self.dirty_while_hidden = false;
                        self.prefetch_visible_snapshot_assets();
                    }
                    self.runtime.platform.window_focus.bring_main_to_front(true);
                    self.focus.invalidate();
                    self.focus.sync_layer(self.fsm.focus_layer(), window, cx);
                }
                ShellEffect::HideWindow => {
                    // Destroy the GPUI window and swapchain completely under AutoHide so idle
                    // background memory drops to minimal working-set levels (~2 MiB).
                    self.eviction_gen = self.eviction_gen.wrapping_add(1);
                    self.in_flight_blobs.clear();
                    let _ = self.images.clear_cached_images(window);
                    self.selected_detail = None;
                    window.remove_window();
                    let _ = self.runtime.restore_foreground_now();
                    let on_destroyed = Rc::clone(&self.on_window_destroyed);
                    on_destroyed(cx);
                    return;
                }
                ShellEffect::CollapseToCapsule => {
                    self.eviction_gen = self.eviction_gen.wrapping_add(1);
                    let eviction_gen = self.eviction_gen;
                    let deadline = self.images.mark_hidden(std::time::Instant::now());
                    self.selected_detail = None;
                    window.minimize_window();
                    let _ = self.runtime.restore_foreground_now();
                    self.runtime.trim_idle_memory();
                    self.schedule_eviction_chain(deadline, eviction_gen, window, cx);
                }
                ShellEffect::SyncFocus(layer) => {
                    self.focus.sync_layer(layer, window, cx);
                }
                ShellEffect::LockTransitionWidth(_) => {}
                ShellEffect::TriggerTier0MemoryReclaim => {
                    let _ = self.images.clear_previews_only(window);
                    self.runtime.trim_idle_memory();
                }
                ShellEffect::ExecuteQuickClearHistory => {
                    self.runtime.execute_quick_clear();
                }
            }
        }
        cx.notify();
    }

    pub fn handle_signal(
        &mut self,
        signal: UiSignal,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        match signal {
            UiSignal::SnapshotUpdated => {
                if !self.is_panel_visible() {
                    self.dirty_while_hidden = true;
                    return;
                }
                self.prefetch_visible_snapshot_assets();
                cx.notify();
            }
            UiSignal::DetailLoaded(detail) => {
                if !self.is_panel_visible() {
                    self.dirty_while_hidden = true;
                    return;
                }
                if self.selected_id == Some(detail.id) {
                    if let Some(ref hash) = detail.blob_ref
                        && self.images.get_preview(hash).is_none()
                    {
                        self.runtime.request_blob(hash.to_string(), false);
                    }
                    self.selected_detail = Some(detail);
                    cx.notify();
                }
            }
            UiSignal::BlobBytesLoaded {
                hash,
                is_thumb,
                bytes,
            } => {
                self.in_flight_blobs.remove(&(hash.clone(), is_thumb));
                if !self.is_panel_visible() {
                    self.dirty_while_hidden = true;
                    return;
                }
                if is_thumb {
                    let _ = self.images.put_thumb(hash, bytes);
                } else {
                    let _ = self.images.put_preview(hash, bytes);
                }
                cx.notify();
            }
            UiSignal::QuickClearFinished(report) => {
                let cfg = self.runtime.snapshot().config.clone();
                let copy = CopyBook(cfg.locale);
                self.status_banner = Some(if copy.is_zh() {
                    format!(
                        "已清除 {} 条普通历史 · 已完整保留 {} 条收藏与 {} 条凭据/账号记录（保险箱不受影响）",
                        report.deleted_items,
                        report.preserved_favorites,
                        report.preserved_account_clips
                    )
                } else {
                    format!(
                        "Cleared {} items · Preserved {} favorites & {} account clips (Vault untouched)",
                        report.deleted_items,
                        report.preserved_favorites,
                        report.preserved_account_clips
                    )
                });
                self.selected_id = None;
                self.selected_detail = None;
                cx.notify();
            }
            UiSignal::Hotkey(ev) => match ev {
                HotkeyEventKind::TogglePanelPressed => {
                    let cfg = self.runtime.snapshot().config.clone();
                    let default_mode = if cfg.is_compact_mode {
                        PanelLayoutMode::SlimSingleColumn
                    } else {
                        PanelLayoutMode::DualPane
                    };
                    self.apply_fsm_event(
                        ShellEvent::ToggleHotkeyPressed {
                            default_mode,
                            blur_behavior: cfg.blur_behavior,
                        },
                        window,
                        cx,
                    );
                }
                HotkeyEventKind::ToggleCompactPressed => {
                    let next = match self.fsm.state() {
                        ShellState::Panel {
                            mode: PanelLayoutMode::SlimSingleColumn,
                            ..
                        } => PanelLayoutMode::DualPane,
                        _ => PanelLayoutMode::SlimSingleColumn,
                    };
                    self.apply_fsm_event(ShellEvent::SwitchLayoutMode(next), window, cx);
                }
                HotkeyEventKind::TogglePausePressed => {
                    let _ = self.runtime.toggle_pause();
                    cx.notify();
                }
                HotkeyEventKind::TogglePanelReleased => {}
            },
            UiSignal::Tray(ev) => match ev {
                TrayEvent::PrimaryClick => {
                    let cfg = self.runtime.snapshot().config.clone();
                    let default_mode = if cfg.is_compact_mode {
                        PanelLayoutMode::SlimSingleColumn
                    } else {
                        PanelLayoutMode::DualPane
                    };
                    self.apply_fsm_event(
                        ShellEvent::ToggleHotkeyPressed {
                            default_mode,
                            blur_behavior: cfg.blur_behavior,
                        },
                        window,
                        cx,
                    );
                }
                TrayEvent::Action(action) => match action {
                    TrayMenuAction::TogglePanel => {
                        let cfg = self.runtime.snapshot().config.clone();
                        self.apply_fsm_event(
                            ShellEvent::ToggleHotkeyPressed {
                                default_mode: PanelLayoutMode::DualPane,
                                blur_behavior: cfg.blur_behavior,
                            },
                            window,
                            cx,
                        );
                    }
                    TrayMenuAction::TogglePauseMonitoring => {
                        let _ = self.runtime.toggle_pause();
                        cx.notify();
                    }
                    TrayMenuAction::ClearHistoryKeepFavoritesAndAccounts => {
                        self.runtime.platform.window_focus.bring_main_to_front(true);
                        self.apply_fsm_event(ShellEvent::RequestQuickClearConfirm, window, cx);
                    }
                    TrayMenuAction::OpenSettings => {
                        self.runtime.platform.window_focus.bring_main_to_front(true);
                        self.apply_fsm_event(
                            ShellEvent::SwitchLayoutMode(PanelLayoutMode::Settings),
                            window,
                            cx,
                        );
                    }
                    TrayMenuAction::Quit => cx.quit(),
                },
                TrayEvent::OpenCustomMenu { .. } => {
                    let cfg = self.runtime.snapshot().config.clone();
                    self.apply_fsm_event(
                        ShellEvent::ToggleHotkeyPressed {
                            default_mode: PanelLayoutMode::DualPane,
                            blur_behavior: cfg.blur_behavior,
                        },
                        window,
                        cx,
                    );
                }
            },
            UiSignal::Wakeup => {
                self.runtime.platform.window_focus.bring_main_to_front(true);
                cx.notify();
            }
            UiSignal::OcrFinished(ev) => {
                if !self.is_panel_visible() {
                    self.dirty_while_hidden = true;
                    return;
                }
                match ev.result {
                    Ok(out) => {
                        if self.selected_id == Some(ev.item_id) {
                            self.runtime.request_detail(ev.item_id);
                        }
                        self.status_banner = Some(format!(
                            "OCR ({}): {} chars",
                            out.provider_id,
                            out.full_text.chars().count()
                        ));
                    }
                    Err(err) => {
                        self.status_banner = Some(format!("OCR failed: {err}"));
                    }
                }
                cx.notify();
            }
            UiSignal::Power => {}
        }
    }

    fn mutate_config(
        &mut self,
        mutator: impl FnOnce(&mut AppConfig),
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let mut next = (*self.runtime.snapshot().config).clone();
        let prev_scale = next.ui_scale_percent;
        let prev_prot = next.hide_from_screen_capture;
        mutator(&mut next);
        next.ui_scale_percent = next.ui_scale_percent.clamp(100, 140);
        if next.hide_from_screen_capture != prev_prot {
            let _ = self
                .runtime
                .platform
                .window_frame
                .set_capture_protection(None, next.hide_from_screen_capture);
        }
        if next.ui_scale_percent != prev_scale {
            let scale = UiScale::from_percent(next.ui_scale_percent);
            window.resize(gpui_kit::size(scale.px(720.0), scale.px(500.0)));
        }
        self.runtime.update_config(next);
        cx.notify();
    }

    fn commit_selected_paste(
        &mut self,
        auto_paste: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let snap = self.runtime.snapshot();
        let Some(meta) = self
            .selected_id
            .and_then(|id| snap.rows.iter().find(|r| r.id == id))
            .or_else(|| snap.rows.first())
        else {
            return;
        };
        let item_id = meta.id;
        let item_kind = meta.kind;
        let blur = snap.config.blur_behavior;
        let move_to_top = snap.config.move_to_top_on_use;
        // Stage 1: Dismiss/hide the panel and restore OS foreground focus on the UI thread
        // (performed once inside HideWindow / CollapseToCapsule without duplicate restore calls).
        self.apply_fsm_event(
            ShellEvent::CommitPaste {
                blur_behavior: blur,
            },
            window,
            cx,
        );
        let target = self.runtime.last_captured_foreground();
        // Stage 2: Load the untruncated payload (image blob / file list / full text) on the
        // storage thread, write to clipboard, and run verified auto-paste if enabled.
        self.runtime
            .commit_item_paste(item_id, item_kind, target, auto_paste, move_to_top);
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<'_, Self>) {
        let key = ev.keystroke.key.as_str();
        let snap = self.runtime.snapshot();
        match key {
            "escape" => {
                self.apply_fsm_event(
                    ShellEvent::EscapePressed {
                        blur_behavior: snap.config.blur_behavior,
                    },
                    window,
                    cx,
                );
            }
            "enter" => {
                if matches!(
                    self.fsm.state(),
                    ShellState::Panel {
                        overlay: Some(ActiveOverlay::ConfirmQuickClear),
                        ..
                    }
                ) {
                    let was_visible = self.is_panel_visible();
                    let effects = self.fsm.confirm_quick_clear();
                    self.execute_fsm_effects(effects, was_visible, window, cx);
                    return;
                }
                if matches!(
                    self.fsm.state(),
                    ShellState::Panel {
                        overlay: Some(_),
                        ..
                    }
                ) {
                    return;
                }
                self.commit_selected_paste(
                    snap.config.paste_mode == PasteActionMode::AutoPaste,
                    window,
                    cx,
                );
            }
            "down" if !snap.rows.is_empty() => {
                let cur = self
                    .selected_id
                    .and_then(|id| snap.rows.iter().position(|r| r.id == id))
                    .unwrap_or(0);
                let next_idx = (cur + 1).min(snap.rows.len().saturating_sub(1));
                self.select_item(snap.rows[next_idx].id);
                cx.notify();
            }
            "up" if !snap.rows.is_empty() => {
                let cur = self
                    .selected_id
                    .and_then(|id| snap.rows.iter().position(|r| r.id == id))
                    .unwrap_or(0);
                let next_idx = cur.saturating_sub(1);
                self.select_item(snap.rows[next_idx].id);
                cx.notify();
            }
            _ => {}
        }
    }

    fn render_top_bar(
        &mut self,
        config: &AppConfig,
        is_paused: bool,
        copy: CopyBook,
        paint: PaintCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let PaintCtx {
            glass,
            scale,
            prefer_semibold,
        } = paint;
        let is_slim = matches!(
            self.fsm.state(),
            ShellState::Panel {
                mode: PanelLayoutMode::SlimSingleColumn,
                ..
            }
        );
        let drag_platform = Arc::clone(&self.runtime.platform.window_frame);

        div()
            .w_full()
            .h(scale.px(42.0))
            .flex()
            .items_center()
            .gap(scale.px(8.0))
            .child(
                div()
                    .id("shell-drag-brand")
                    .px(scale.px(4.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(scale.px(6.0))
                    .cursor_grab()
                    .on_mouse_down(MouseButton::Left, move |_, _, _| {
                        drag_platform.begin_native_drag();
                    })
                    .child(render_brand_mark(scale.px(22.0), scale.radius(6.0))),
            )
            .child(
                div()
                    .flex_1()
                    .h(scale.px(34.0))
                    .px(scale.px(10.0))
                    .rounded(scale.radius(10.0))
                    .bg(glass.search_bg)
                    .border(px(0.75))
                    .border_color(glass.search_border)
                    .flex()
                    .items_center()
                    .gap(scale.px(7.0))
                    .child(render_icon(
                        AppIcon::Search,
                        scale.px(14.0),
                        glass.text_muted,
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.search_input).appearance(false)),
                    ),
            )
            .child(
                div()
                    .h(scale.px(34.0))
                    .px(scale.px(6.0))
                    .rounded(scale.radius(10.0))
                    .bg(glass.tool_capsule_bg)
                    .border(px(0.75))
                    .border_color(glass.tool_capsule_border)
                    .flex()
                    .items_center()
                    .gap(scale.px(4.0))
                    .child(secondary_pill_button(
                        "top-toggle-layout",
                        if is_slim {
                            copy.pick("双栏", "Dual")
                        } else {
                            copy.pick("紧凑", "Slim")
                        },
                        Some(if is_slim {
                            AppIcon::ExpandSidebar
                        } else {
                            AppIcon::CollapseSidebar
                        }),
                        false,
                        glass,
                        scale,
                        Box::new(cx.listener(|this, _, win, cx| {
                            let target = match this.fsm.state() {
                                ShellState::Panel {
                                    mode: PanelLayoutMode::SlimSingleColumn,
                                    ..
                                } => PanelLayoutMode::DualPane,
                                _ => PanelLayoutMode::SlimSingleColumn,
                            };
                            this.apply_fsm_event(ShellEvent::SwitchLayoutMode(target), win, cx);
                        })),
                    ))
                    .child(secondary_pill_button(
                        "top-toggle-pause",
                        if is_paused {
                            copy.pick("已暂停", "Paused")
                        } else {
                            copy.pick("监听中", "Live")
                        },
                        Some(AppIcon::Pause),
                        is_paused,
                        glass,
                        scale,
                        Box::new(cx.listener(|this, _, _, cx| {
                            let _ = this.runtime.toggle_pause();
                            cx.notify();
                        })),
                    ))
                    .child(secondary_pill_button(
                        "top-open-settings",
                        copy.pick("设置", "Settings"),
                        Some(AppIcon::Settings),
                        false,
                        glass,
                        scale,
                        Box::new(cx.listener(|this, _, win, cx| {
                            this.apply_fsm_event(
                                ShellEvent::SwitchLayoutMode(PanelLayoutMode::Settings),
                                win,
                                cx,
                            );
                        })),
                    ))
                    .child(close_circle_button(
                        "top-hide-btn",
                        glass,
                        scale,
                        Box::new(cx.listener(|this, _, win, cx| {
                            let blur = this.runtime.snapshot().config.blur_behavior;
                            this.apply_fsm_event(
                                ShellEvent::EscapePressed {
                                    blur_behavior: blur,
                                },
                                win,
                                cx,
                            );
                        })),
                    )),
            )
            .when(config.hide_from_screen_capture, |el| {
                el.child(
                    div()
                        .px(scale.px(6.0))
                        .py(scale.px(3.0))
                        .rounded(scale.radius(6.0))
                        .bg(glass.status_green_bg)
                        .text_size(scale.font(10.0))
                        .font_weight(ui_weight_bold(prefer_semibold))
                        .text_color(glass.status_green_text)
                        .child(copy.pick("隐私", "Priv")),
                )
            })
            .into_any_element()
    }

    fn render_filter_track(
        &mut self,
        copy: CopyBook,
        glass: &GlassTokens,
        scale: UiScale,
        prefer_semibold: bool,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let mut bar = div()
            .w_full()
            .p(scale.px(3.0))
            .rounded(scale.radius(10.0))
            .bg(glass.recessed_track_bg)
            .border(px(0.75))
            .border_color(glass.recessed_track_border)
            .flex()
            .items_center()
            .gap(scale.px(2.0));

        for &tab in FilterTab::ALL {
            let active = self.active_tab == tab;
            let hover_bg = glass.row_hover_bg;
            let mut item = div()
                .id(("filter-tab", tab as usize))
                .flex_1()
                .h(scale.px(26.0))
                .px(scale.px(4.0))
                .rounded(scale.radius(7.0))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    this.dispatch_query();
                    cx.notify();
                }));

            if active {
                item = item
                    .bg(glass.pill_thumb_bg)
                    .border(px(0.75))
                    .border_color(glass.pill_thumb_border)
                    .child(
                        div()
                            .text_size(scale.font(11.0))
                            .font_weight(ui_weight_bold(prefer_semibold))
                            .text_color(glass.accent_text)
                            .child(copy.filter_tab(tab)),
                    );
            } else {
                item = item.hover(move |s| s.bg(hover_bg)).child(
                    div()
                        .text_size(scale.font(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(glass.text_secondary)
                        .child(copy.filter_tab(tab)),
                );
            }
            bar = bar.child(item);
        }

        bar.into_any_element()
    }

    fn render_clip_row(
        &mut self,
        row: &ClipRowMeta,
        selected: bool,
        mask_sensitive: bool,
        paint: PaintCtx<'_>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let PaintCtx {
            glass,
            scale,
            prefer_semibold,
        } = paint;
        let id = row.id;
        let display_title = if mask_sensitive && row.is_sensitive {
            row.masked_title
                .as_deref()
                .unwrap_or("•••••••• (Protected)")
                .to_owned()
        } else {
            row.title.to_string()
        };
        let thumb_img = row
            .thumb_hash
            .and_then(|h| self.images.get_thumb(&h.to_hex()));

        let kind_icon = match row.kind {
            ClipKind::Image => AppIcon::Image,
            ClipKind::Files => AppIcon::File,
            ClipKind::Text | ClipKind::RichText => AppIcon::Text,
        };
        let hover_bg = glass.row_hover_bg;

        div()
            .id(("clip-row", id.0 as usize))
            .w_full()
            .h(scale.px(54.0))
            .px(scale.px(10.0))
            .py(scale.px(6.0))
            .rounded(scale.radius(10.0))
            .bg(if selected {
                glass.selected_row_bg
            } else {
                gpui_kit::transparent_black()
            })
            .border(px(0.75))
            .border_color(if selected {
                glass.selected_row_border
            } else {
                gpui_kit::transparent_black()
            })
            .hover(move |s| if selected { s } else { s.bg(hover_bg) })
            .flex()
            .items_center()
            .gap(scale.px(9.0))
            .cursor_pointer()
            .on_click(
                cx.listener(move |this, ev: &gpui_kit::ClickEvent, win, cx| {
                    this.select_item(id);
                    if ev.click_count() >= 2 {
                        let auto =
                            this.runtime.snapshot().config.paste_mode == PasteActionMode::AutoPaste;
                        this.commit_selected_paste(auto, win, cx);
                    }
                    cx.notify();
                }),
            )
            .child(
                div()
                    .w(scale.px(28.0))
                    .h(scale.px(28.0))
                    .rounded(scale.radius(7.0))
                    .bg(glass.card_bg_subtle)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(if let Some(im) = thumb_img {
                        img(ImageSource::Image(im))
                            .size_full()
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        render_icon(kind_icon, scale.px(14.0), glass.text_secondary)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(scale.px(2.0))
                    .child(
                        div()
                            .w_full()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(scale.font(12.0))
                            .line_height(scale.px(16.0))
                            .font_weight(if selected {
                                ui_weight_bold(prefer_semibold)
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(glass.text_strong)
                            .child(display_title),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(scale.px(6.0))
                            .text_size(scale.font(10.0))
                            .text_color(glass.text_muted)
                            .child(if row.subtitle.is_empty() {
                                SharedString::from(row.kind.as_str())
                            } else {
                                SharedString::from(row.subtitle.to_string())
                            }),
                    ),
            )
            .when(row.is_favorite, |el| {
                el.child(render_icon(
                    AppIcon::StarFill,
                    scale.px(12.0),
                    glass.accent_primary,
                ))
            })
            .into_any_element()
    }
}

impl Render for ClipboardXApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if !self.window_configured {
            self.window_configured = true;
            let _ = self.runtime.platform.window_frame.remember_main_window();
            self.runtime
                .platform
                .window_frame
                .configure_shadow_frame(None, 0, 16);
            let cfg = self.runtime.snapshot().config.clone();
            let _ = self
                .runtime
                .platform
                .window_frame
                .set_capture_protection(None, cfg.hide_from_screen_capture);
            self.focus.sync_layer(self.fsm.focus_layer(), window, cx);
        }

        let snap = self.runtime.snapshot();
        let cfg = &snap.config;
        let scale = UiScale::from_config(cfg);
        let copy = CopyBook(cfg.locale);
        let sig = theme_signature_for_config(cfg, window.appearance());
        let (_palette, glass) = self.glass_cache.get_or_derive(sig);
        let prefer_semibold = true;

        let in_settings = matches!(
            self.fsm.state(),
            ShellState::Panel {
                mode: PanelLayoutMode::Settings,
                ..
            }
        );
        let is_slim = matches!(
            self.fsm.state(),
            ShellState::Panel {
                mode: PanelLayoutMode::SlimSingleColumn,
                ..
            }
        );
        let show_quick_clear_modal = matches!(
            self.fsm.state(),
            ShellState::Panel {
                overlay: Some(ActiveOverlay::ConfirmQuickClear),
                ..
            }
        );

        let body: AnyElement = if in_settings {
            let view_handle = cx.entity().clone();
            let on_mutate: Rc<ConfigMutator> = Rc::new(Box::new(move |mutator, win, cx| {
                view_handle.update(cx, |this, cx| {
                    this.mutate_config(mutator, win, cx);
                });
            }));

            let view_tab = cx.entity().clone();
            let on_select_tab =
                Box::new(move |tab: SettingsTab, _win: &mut Window, cx: &mut App| {
                    view_tab.update(cx, |this, cx| {
                        this.settings_tab = tab;
                        cx.notify();
                    });
                });

            render_settings_view(SettingsViewParams {
                active_tab: self.settings_tab,
                config: cfg,
                ocr_capability: &snap.ocr_capability,
                status_banner: self.status_banner.as_deref(),
                copy,
                glass: &glass,
                scale,
                prefer_semibold,
                on_select_tab,
                on_close: Box::new(cx.listener(|this, _, win, cx| {
                    let target = if this.runtime.snapshot().config.is_compact_mode {
                        PanelLayoutMode::SlimSingleColumn
                    } else {
                        PanelLayoutMode::DualPane
                    };
                    this.apply_fsm_event(ShellEvent::SwitchLayoutMode(target), win, cx);
                })),
                on_mutate_config: on_mutate,
                on_request_quick_clear: Box::new(cx.listener(|this, _, win, cx| {
                    this.apply_fsm_event(ShellEvent::RequestQuickClearConfirm, win, cx);
                })),
            })
        } else {
            let paint = PaintCtx {
                glass: &glass,
                scale,
                prefer_semibold,
            };
            let top_bar = self.render_top_bar(cfg, snap.is_monitoring_paused, copy, paint, cx);
            let filter_track = self.render_filter_track(copy, &glass, scale, prefer_semibold, cx);

            let row_count = snap.rows.len();
            let rows_arc = Arc::clone(&snap.rows);
            let selected_id = self.selected_id;
            let mask_sens = cfg.mask_sensitive_preview;

            let list_el = uniform_list(
                "clip-virtual-list",
                row_count,
                cx.processor(move |this, range: std::ops::Range<usize>, _win, cx| {
                    let row_paint = PaintCtx {
                        glass: &glass,
                        scale,
                        prefer_semibold,
                    };
                    range
                        .filter_map(|idx| rows_arc.get(idx))
                        .map(|row| {
                            this.render_clip_row(
                                row,
                                selected_id == Some(row.id),
                                mask_sens,
                                row_paint,
                                cx,
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .track_scroll(&self.list_scroll)
            .flex_1()
            .w_full();

            let left_island = div()
                .w(if is_slim {
                    px(scale.dim(340.0))
                } else {
                    px(scale.dim(300.0))
                })
                .when(is_slim, |el| el.flex_1())
                .h_full()
                .flex_shrink_0()
                .p(scale.px(8.0))
                .rounded(scale.radius(14.0))
                .bg(glass.island_left_bg)
                .border(px(0.75))
                .border_color(glass.island_left_border)
                .flex()
                .flex_col()
                .gap(scale.px(6.0))
                .child(filter_track)
                .child(list_el);

            let selected_meta = self
                .selected_id
                .and_then(|id| snap.rows.iter().find(|r| r.id == id))
                .or_else(|| snap.rows.first());
            let detail_ref = self
                .selected_detail
                .as_ref()
                .filter(|d| selected_meta.is_some_and(|m| m.id == d.id));
            let preview_img = detail_ref
                .and_then(|d| d.blob_ref.as_deref())
                .and_then(|h| self.images.get_preview(h));

            let preview_actions = selected_meta.map(|meta| {
                let id = meta.id;
                let next_fav = !meta.is_favorite;
                let ocr_cb = (meta.kind == ClipKind::Image).then(|| {
                    let item_id = meta.id;
                    let blob_hash =
                        detail_ref.and_then(|d| d.blob_ref.as_ref().map(|s| s.to_string()));
                    Box::new(cx.listener(move |this, _, _, _| {
                        if let Some(ref hash) = blob_hash {
                            this.runtime.request_ocr_for_blob(item_id, hash.clone());
                        }
                    })) as cbx_ui_primitives::ClickCallback
                });
                PreviewActions {
                    on_paste: Box::new(cx.listener(|this, _, win, cx| {
                        this.commit_selected_paste(true, win, cx);
                    })),
                    on_copy_plain: Box::new(cx.listener(|this, _, win, cx| {
                        this.commit_selected_paste(false, win, cx);
                    })),
                    on_toggle_favorite: Box::new(cx.listener(move |this, _, _, cx| {
                        this.runtime.toggle_favorite(id, next_fav);
                        cx.notify();
                    })),
                    on_delete: Box::new(cx.listener(move |this, _, _, cx| {
                        this.runtime.delete_clip(id);
                        this.selected_id = None;
                        this.selected_detail = None;
                        cx.notify();
                    })),
                    on_run_ocr: ocr_cb,
                }
            });

            let mut main_split = div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .gap(scale.px(10.0))
                .child(left_island);

            if !is_slim {
                main_split = main_split.child(render_preview_pane(PreviewPaneParams {
                    selected: selected_meta,
                    detail: detail_ref,
                    preview_image: preview_img,
                    copy,
                    glass: &glass,
                    scale,
                    prefer_semibold,
                    actions: preview_actions,
                }));
            }

            div()
                .w_full()
                .h_full()
                .flex()
                .flex_col()
                .gap(scale.px(10.0))
                .child(top_bar)
                .child(main_split)
                .into_any_element()
        };

        div()
            .id("clipboardx-root-shell")
            .track_focus(&self.focus.panel_host)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .p(scale.px(12.0))
            .rounded(scale.radius(18.0))
            .bg(glass.shell_bg)
            .border(px(1.0))
            .border_color(glass.shell_border)
            .shadow(vec![BoxShadow {
                color: with_alpha(gpui_kit::black(), 0.24),
                offset: point(px(0.0), px(12.0)),
                blur_radius: px(28.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .font_family(ui_font_family())
            .relative()
            .overflow_hidden()
            .child(body)
            .when(show_quick_clear_modal, |el| {
                el.child(render_quick_clear_confirm_modal(
                    copy,
                    &glass,
                    scale,
                    prefer_semibold,
                    &self.focus.overlay,
                    Box::new(cx.listener(|this, _, win, cx| {
                        this.apply_fsm_event(ShellEvent::DismissOverlay, win, cx);
                    })),
                    Box::new(cx.listener(|this, _, win, cx| {
                        let was_visible = this.is_panel_visible();
                        let effects = this.fsm.confirm_quick_clear();
                        this.execute_fsm_effects(effects, was_visible, win, cx);
                    })),
                ))
            })
    }
}
