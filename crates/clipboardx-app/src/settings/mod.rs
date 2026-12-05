mod about;
mod appearance;
mod general;
mod ocr;
mod shared;
mod storage;
mod vault;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use clipboardx_core::detect_default_ditto_db_path;
use clipboardx_model::{
    AppConfig, CapsuleExpandTrigger, HotkeyTriggerMode, LayoutSpec, Locale, PlatformCapabilities,
    SelfUpdateStrategy, SettingsTab, ThemeMode, UpdateChannel, WindowBlurBehavior,
};
use clipboardx_ocr::InstalledOcrPlugin;
use clipboardx_platform::{
    CapturedHotkeyEvent, HotkeyCaptureGuard, is_own_process_foreground, is_reserved_system_hotkey,
    start_hotkey_capture,
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, FontWeight, Hsla, KeyDownEvent,
    MouseButton, Render, SharedString, Subscription, Window, div, px,
};
use rust_i18n::t;

use crate::icons::{
    AppIcon, app_icon, brand_app_icon, reset_blind_drag_click_guard, was_blind_drag_consumed,
};
use crate::shell::spring::{SpringConfig, SpringState};
use crate::state::{AppRuntime, HotkeySlot, StorageBreakdown};
use crate::theme::glass::with_alpha;
use crate::theme::{
    GlassTokens, LiquidPillSpring, ThemePalette, mono_font_family, sync_component_theme,
    ui_font_family, ui_weight_bold,
};

use self::appearance::UI_SCALE_PRESETS;
use self::general::{CAPSULE_LEAVE_DELAY_OPTIONS, PIN_OPACITY_PRESETS};
use self::shared::{
    CloseCallback, SegmentClickHandler, SlidingSegmentSpec, ToggleMotion, ToggleSpringBank,
    secondary_pill, semantic_badge_colors, sliding_segment_bar, spx, uniform_track_slot_widths,
};
use self::vault::{OTP_EXPIRE_OPTIONS, VAULT_TIMEOUT_OPTIONS, push_unique_blacklist_app};

/// Horizontal entrance slide distance (`+14px -> 0`) when switching between settings tabs.
const TAB_ENTER_SLIDE_X: f32 = 14.0;

/// Apple Liquid Glass v2 settings center (`716×460` baseline):
/// floating glass navigation sidebar (`178×scale`) with liquid back pill + colored round-badge
/// navigation rows + sliding language pill, paired with an independent floating glass content island.
pub struct SettingsView {
    pub(super) runtime: Rc<AppRuntime>,
    pub(super) on_close: CloseCallback,
    focus_handle: FocusHandle,
    pub active_tab: SettingsTab,
    palette: ThemePalette,
    pub(super) blacklist_input: Entity<InputState>,
    pub(super) blacklist_adding: bool,
    pub(super) ignore_regex_input: Entity<InputState>,
    pub(super) ignore_regex_adding: bool,
    pub(super) ignore_regex_error: Option<String>,
    pub(super) running_apps: Vec<String>,
    pub(super) recording_hotkey: Option<HotkeySlot>,
    hotkey_capture_guard: Option<HotkeyCaptureGuard>,
    hotkey_capture_epoch: u64,
    pub(super) hotkey_error: Option<String>,
    pub(super) vault_old_pass_input: Entity<InputState>,
    pub(super) vault_new_pass_input: Entity<InputState>,
    pub(super) vault_pass_changing: bool,
    pub(super) vault_pass_status: Option<(String, bool)>,
    pub(super) cbx_pass_input: Entity<InputState>,
    pub(super) cbx_pass_expanded: bool,
    pub(super) storage_status: Option<(String, bool)>,
    pub(super) ocr_status: Option<String>,
    pub(super) cached_total_count: u64,
    pub(super) cached_storage_usage: StorageBreakdown,
    pub(super) cached_ditto_path: Option<PathBuf>,
    pub(super) ditto_importing: bool,
    pub(super) cached_ocr_plugins: Vec<InstalledOcrPlugin>,
    pub(super) cached_capabilities: PlatformCapabilities,
    pub(super) cached_update_strategy: SelfUpdateStrategy,
    pub(super) surface_hex_input: Entity<InputState>,
    pub(super) accent_hex_input: Entity<InputState>,
    pub(super) custom_color_error: Option<String>,
    lang_pill_spring: LiquidPillSpring,
    pub(super) hotkey_mode_pill_spring: LiquidPillSpring,
    pub(super) blur_behavior_pill_spring: LiquidPillSpring,
    pub(super) capsule_trigger_pill_spring: LiquidPillSpring,
    pub(super) capsule_leave_delay_pill_spring: LiquidPillSpring,
    pub(super) pin_opacity_pill_spring: LiquidPillSpring,
    pub(super) theme_mode_pill_spring: LiquidPillSpring,
    pub(super) ui_scale_pill_spring: LiquidPillSpring,
    pub(super) vault_timeout_pill_spring: LiquidPillSpring,
    pub(super) otp_expire_pill_spring: LiquidPillSpring,
    pub(super) update_channel_pill_spring: LiquidPillSpring,
    toggle_springs: ToggleSpringBank,
    tab_enter_spring: Option<(SpringState, Instant)>,
    anim_frame_scheduled: bool,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for SettingsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl SettingsView {
    pub fn new(
        runtime: Rc<AppRuntime>,
        on_close: CloseCallback,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let cfg = runtime.snapshot_config();
        let palette = ThemePalette::resolve_for_config(&cfg, window.appearance());
        sync_component_theme(&palette, Some(window), cx);

        let focus_handle = cx.focus_handle();
        let blacklist_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("settings.vault_privacy.blacklist_placeholder").to_string())
        });
        let ignore_regex_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("settings.vault_privacy.ignore_regex_placeholder").to_string())
        });
        let cbx_pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t!("settings.storage.cbx_pass_placeholder").to_string())
        });
        let vault_old_pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t!("vault.passphrase_placeholder").to_string())
        });
        let vault_new_pass_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t!("vault.passphrase_placeholder").to_string())
        });
        let init_surface = cfg.custom_surface_hex.clone().unwrap_or_default();
        let init_accent = cfg.custom_accent_hex.clone().unwrap_or_default();
        let surface_hex_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("#F3F1EC");
            if !init_surface.is_empty() {
                st.set_value(init_surface, window, cx);
            }
            st
        });
        let accent_hex_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("#007AFF");
            if !init_accent.is_empty() {
                st.set_value(init_accent, window, cx);
            }
            st
        });

        let sub = cx.subscribe_in(&blacklist_input, window, |this, state, ev, win, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                let raw = state.read(cx).value().to_string();
                let trimmed = raw.trim().to_owned();
                if !trimmed.is_empty() {
                    this.runtime.update_config(|cfg| {
                        push_unique_blacklist_app(&mut cfg.app_blacklist, trimmed);
                    });
                    state.update(cx, |s, cx| s.set_value("", win, cx));
                    this.blacklist_adding = false;
                    cx.notify();
                }
            }
        });
        let sub_ignore_regex =
            cx.subscribe_in(&ignore_regex_input, window, |this, _state, ev, win, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_ignore_regex_rule(win, cx);
                }
            });
        let sub_vault_pw = cx.subscribe_in(
            &vault_new_pass_input,
            window,
            |this, _state, ev, win, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_vault_passphrase_change(win, cx);
                }
            },
        );
        let sub_surface_hex =
            cx.subscribe_in(&surface_hex_input, window, |this, _state, ev, win, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.apply_surface_hex_input(win, cx);
                }
            });
        let sub_accent_hex =
            cx.subscribe_in(&accent_hex_input, window, |this, _state, ev, win, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.apply_accent_hex_input(win, cx);
                }
            });

        let cached_capabilities = runtime.capabilities();
        let cached_update_strategy = runtime.self_update_strategy();

        Self {
            runtime,
            on_close,
            focus_handle,
            active_tab: SettingsTab::General,
            palette,
            blacklist_input,
            blacklist_adding: false,
            ignore_regex_input,
            ignore_regex_adding: false,
            ignore_regex_error: None,
            running_apps: Vec::new(),
            recording_hotkey: None,
            hotkey_capture_guard: None,
            hotkey_capture_epoch: 0,
            hotkey_error: None,
            vault_old_pass_input,
            vault_new_pass_input,
            vault_pass_changing: false,
            vault_pass_status: None,
            cbx_pass_input,
            cbx_pass_expanded: false,
            storage_status: None,
            ocr_status: None,
            cached_total_count: 0,
            cached_storage_usage: StorageBreakdown::default(),
            cached_ditto_path: detect_default_ditto_db_path(),
            ditto_importing: false,
            cached_ocr_plugins: Vec::new(),
            cached_capabilities,
            cached_update_strategy,
            surface_hex_input,
            accent_hex_input,
            custom_color_error: None,
            lang_pill_spring: LiquidPillSpring::new(usize::from(cfg.locale == Locale::EnUs)),
            hotkey_mode_pill_spring: LiquidPillSpring::new(hotkey_mode_index(
                cfg.hotkey_trigger_mode,
            )),
            blur_behavior_pill_spring: LiquidPillSpring::new(usize::from(
                cfg.blur_behavior == WindowBlurBehavior::AutoHide,
            )),
            capsule_trigger_pill_spring: LiquidPillSpring::new(usize::from(
                cfg.capsule_expand_trigger == CapsuleExpandTrigger::Click,
            )),
            capsule_leave_delay_pill_spring: LiquidPillSpring::new(
                CAPSULE_LEAVE_DELAY_OPTIONS
                    .iter()
                    .position(|&(ms, _)| ms == cfg.normalized_capsule_leave_collapse_delay_ms())
                    .unwrap_or(0),
            ),
            pin_opacity_pill_spring: LiquidPillSpring::new(
                PIN_OPACITY_PRESETS
                    .iter()
                    .position(|&p| p == cfg.pin_default_opacity_percent)
                    .unwrap_or(0),
            ),
            theme_mode_pill_spring: LiquidPillSpring::new(theme_mode_index(cfg.theme_mode)),
            ui_scale_pill_spring: LiquidPillSpring::new(
                UI_SCALE_PRESETS
                    .iter()
                    .position(|&p| p == cfg.normalized_ui_scale_percent())
                    .unwrap_or(0),
            ),
            vault_timeout_pill_spring: LiquidPillSpring::new(
                VAULT_TIMEOUT_OPTIONS
                    .iter()
                    .position(|&m| m == cfg.vault_timeout_minutes)
                    .unwrap_or(0),
            ),
            otp_expire_pill_spring: LiquidPillSpring::new(
                OTP_EXPIRE_OPTIONS
                    .iter()
                    .position(|&(s, _)| s == cfg.auto_expire_otp_seconds)
                    .unwrap_or(0),
            ),
            update_channel_pill_spring: LiquidPillSpring::new(usize::from(
                cfg.update_channel == UpdateChannel::Beta,
            )),
            toggle_springs: ToggleSpringBank::default(),
            tab_enter_spring: None,
            anim_frame_scheduled: false,
            _subscriptions: vec![
                sub,
                sub_ignore_regex,
                sub_vault_pw,
                sub_surface_hex,
                sub_accent_hex,
            ],
        }
    }

    pub fn focus_self(&self, window: &mut Window, cx: &mut App) {
        window.focus(&self.focus_handle, cx);
    }

    /// Refreshes disk/DB metrics for the currently active tab outside VSync animation frames.
    pub fn refresh_active_tab_metrics(&mut self) {
        self.refresh_tab_metrics(self.active_tab);
    }

    /// Switches the settings center to `tab`, clearing transient inline form state and triggering
    /// a subtle horizontal slide-in + fade entrance (`+14px -> 0`, `SpringConfig::fluid_gentle()`).
    pub fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<'_, Self>) {
        let changed = self.active_tab != tab;
        self.active_tab = tab;
        self.storage_status = None;
        self.ocr_status = None;
        self.blacklist_adding = false;
        self.ignore_regex_adding = false;
        self.ignore_regex_error = None;
        self.stop_hotkey_recording();
        self.hotkey_error = None;
        self.vault_pass_changing = false;
        self.vault_pass_status = None;
        self.refresh_tab_metrics(tab);

        let smooth = self.runtime.snapshot_config().smooth_collapse_animation;
        if changed && smooth {
            self.tab_enter_spring = Some((
                SpringState::new(TAB_ENTER_SLIDE_X, 0.0, SpringConfig::fluid_gentle()),
                Instant::now(),
            ));
        } else {
            self.tab_enter_spring = None;
        }
        cx.notify();
    }

    /// Triggers an elastic knob displacement animation for toggle `id` toward `new_enabled`.
    fn trigger_toggle_motion(&mut self, id: &'static str, new_enabled: bool) {
        let smooth = self.runtime.snapshot_config().smooth_collapse_animation;
        self.toggle_springs.trigger(id, new_enabled, smooth);
    }

    /// Reads the live elastic motion snapshot for toggle `id`.
    fn toggle_motion(&self, id: &'static str, enabled: bool) -> ToggleMotion {
        self.toggle_springs.motion_for(id, enabled)
    }

    pub(super) fn refresh_tab_metrics(&mut self, tab: SettingsTab) {
        match tab {
            SettingsTab::StorageBackup => {
                self.cached_total_count = self.runtime.service.total_count().unwrap_or(0);
                self.cached_storage_usage = self.runtime.storage_breakdown();
                self.cached_ditto_path = detect_default_ditto_db_path();
            }
            SettingsTab::OcrPlugins => {
                self.cached_ocr_plugins = self.runtime.list_ocr_plugins();
            }
            SettingsTab::AboutUpdates => {
                self.cached_capabilities = self.runtime.capabilities();
                self.cached_update_strategy = self.runtime.self_update_strategy();
            }
            _ => {}
        }
    }

    /// Updates the rendered theme palette smoothly during the 280ms theme cross-fade.
    pub fn set_animated_palette(&mut self, palette: ThemePalette, cx: &mut Context<'_, Self>) {
        self.palette = palette;
        cx.notify();
    }

    pub fn refresh_locale_placeholders(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.blacklist_input.update(cx, |state, cx| {
            state.set_placeholder(
                t!("settings.vault_privacy.blacklist_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.ignore_regex_input.update(cx, |state, cx| {
            state.set_placeholder(
                t!("settings.vault_privacy.ignore_regex_placeholder").to_string(),
                window,
                cx,
            );
        });
        self.cbx_pass_input.update(cx, |state, cx| {
            state.set_placeholder(
                t!("settings.storage.cbx_pass_placeholder").to_string(),
                window,
                cx,
            );
        });
        let pass_ph = t!("vault.passphrase_placeholder").to_string();
        self.vault_old_pass_input.update(cx, |state, cx| {
            state.set_placeholder(pass_ph.clone(), window, cx);
        });
        self.vault_new_pass_input.update(cx, |state, cx| {
            state.set_placeholder(pass_ph, window, cx);
        });
        cx.notify();
    }

    fn compute_content_inner_width(cfg: &AppConfig, window: &Window, nav_width: f32) -> f32 {
        let viewport_w = f32::from(window.viewport_size().width);
        let shell_w = if viewport_w > 1.0 {
            let visual_w = viewport_w - crate::shell::window_shadow_margin() * 2.0;
            if visual_w >= 400.0 {
                visual_w
            } else {
                cfg.effective_dual_width()
            }
        } else {
            cfg.effective_dual_width()
        };
        // Subtract: settings-root p(10)*2 + gap(10) + nav_width + right island border(2) + px(18)*2
        (shell_w - nav_width - 68.0).max(260.0)
    }

    fn sync_all_springs(
        &mut self,
        cfg: &AppConfig,
        lang_slot_widths: &[f32; 2],
        content_inner_w: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let smooth = cfg.smooth_collapse_animation;
        let full_w2 = uniform_track_slot_widths(content_inner_w, 2, 2.5, 2.0);
        let full_w3 = uniform_track_slot_widths(content_inner_w, 3, 2.5, 2.0);
        let full_w4 = uniform_track_slot_widths(content_inner_w, 4, 2.5, 2.0);
        let full_w5 = uniform_track_slot_widths(content_inner_w, 5, 2.5, 2.0);

        self.lang_pill_spring.set_target_widths(
            usize::from(cfg.locale == Locale::EnUs),
            lang_slot_widths,
            2.0,
            2.0,
            smooth,
        );
        self.hotkey_mode_pill_spring.set_target_widths(
            hotkey_mode_index(cfg.hotkey_trigger_mode),
            &full_w3,
            2.0,
            2.5,
            smooth,
        );
        self.blur_behavior_pill_spring.set_target_widths(
            usize::from(cfg.blur_behavior == WindowBlurBehavior::AutoHide),
            &full_w2,
            2.0,
            2.5,
            smooth,
        );
        self.capsule_trigger_pill_spring.set_target_widths(
            usize::from(cfg.capsule_expand_trigger == CapsuleExpandTrigger::Click),
            &full_w2,
            2.0,
            2.5,
            smooth,
        );
        if let Some(leave_idx) = CAPSULE_LEAVE_DELAY_OPTIONS
            .iter()
            .position(|&(ms, _)| ms == cfg.normalized_capsule_leave_collapse_delay_ms())
        {
            self.capsule_leave_delay_pill_spring
                .set_target_widths(leave_idx, &full_w5, 2.0, 2.5, smooth);
        }
        if let Some(pin_idx) = PIN_OPACITY_PRESETS
            .iter()
            .position(|&p| p == cfg.pin_default_opacity_percent)
        {
            self.pin_opacity_pill_spring.set_target_widths(
                pin_idx,
                &general::PIN_OPACITY_SLOT_WIDTHS,
                2.0,
                2.0,
                smooth,
            );
        }
        self.theme_mode_pill_spring.set_target_widths(
            theme_mode_index(cfg.theme_mode),
            &full_w3,
            2.0,
            2.5,
            smooth,
        );
        if let Some(scale_idx) = UI_SCALE_PRESETS
            .iter()
            .position(|&p| p == cfg.normalized_ui_scale_percent())
        {
            self.ui_scale_pill_spring.set_target_widths(
                scale_idx,
                &appearance::UI_SCALE_SLOT_WIDTHS,
                2.0,
                2.0,
                smooth,
            );
        }
        if let Some(timeout_idx) = VAULT_TIMEOUT_OPTIONS
            .iter()
            .position(|&m| m == cfg.vault_timeout_minutes)
        {
            self.vault_timeout_pill_spring.set_target_widths(
                timeout_idx,
                &full_w4,
                2.0,
                2.5,
                smooth,
            );
        }
        if let Some(otp_idx) = OTP_EXPIRE_OPTIONS
            .iter()
            .position(|&(s, _)| s == cfg.auto_expire_otp_seconds)
        {
            self.otp_expire_pill_spring
                .set_target_widths(otp_idx, &full_w4, 2.0, 2.5, smooth);
        }
        self.update_channel_pill_spring.set_target_widths(
            usize::from(cfg.update_channel == UpdateChannel::Beta),
            &about::CHANNEL_SLOT_WIDTHS,
            2.0,
            2.0,
            smooth,
        );

        self.schedule_anim_frame(window, cx);
    }

    fn has_active_animations(&self) -> bool {
        self.lang_pill_spring.is_animating()
            || self.hotkey_mode_pill_spring.is_animating()
            || self.blur_behavior_pill_spring.is_animating()
            || self.capsule_trigger_pill_spring.is_animating()
            || self.capsule_leave_delay_pill_spring.is_animating()
            || self.pin_opacity_pill_spring.is_animating()
            || self.theme_mode_pill_spring.is_animating()
            || self.ui_scale_pill_spring.is_animating()
            || self.vault_timeout_pill_spring.is_animating()
            || self.otp_expire_pill_spring.is_animating()
            || self.update_channel_pill_spring.is_animating()
            || self.toggle_springs.is_animating()
            || self.tab_enter_spring.is_some()
    }

    fn tick_tab_enter_spring(&mut self) -> bool {
        let Some((mut spring, prev_tick)) = self.tab_enter_spring.take() else {
            return false;
        };
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(prev_tick)
            .as_secs_f32()
            .clamp(1.0 / 240.0, 0.05);
        spring.step(dt);
        if spring.is_settled() {
            false
        } else {
            self.tab_enter_spring = Some((spring, now));
            true
        }
    }

    fn tab_enter_offset_and_opacity(&self) -> (f32, f32) {
        let Some((spring, _)) = &self.tab_enter_spring else {
            return (0.0, 1.0);
        };
        let offset_x = spring.position.clamp(-2.0, TAB_ENTER_SLIDE_X);
        let ratio = (offset_x.max(0.0) / TAB_ENTER_SLIDE_X).clamp(0.0, 1.0);
        let opacity = (1.0 - ratio * 0.72).clamp(0.28, 1.0);
        (offset_x, opacity)
    }

    fn schedule_anim_frame(&mut self, window: &Window, cx: &mut Context<'_, Self>) {
        if self.anim_frame_scheduled || !self.has_active_animations() {
            return;
        }
        self.anim_frame_scheduled = true;
        let weak = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.anim_frame_scheduled = false;
                let keep_going = this.lang_pill_spring.tick_now()
                    | this.hotkey_mode_pill_spring.tick_now()
                    | this.blur_behavior_pill_spring.tick_now()
                    | this.capsule_trigger_pill_spring.tick_now()
                    | this.capsule_leave_delay_pill_spring.tick_now()
                    | this.pin_opacity_pill_spring.tick_now()
                    | this.theme_mode_pill_spring.tick_now()
                    | this.ui_scale_pill_spring.tick_now()
                    | this.vault_timeout_pill_spring.tick_now()
                    | this.otp_expire_pill_spring.tick_now()
                    | this.update_channel_pill_spring.tick_now()
                    | this.toggle_springs.tick_now()
                    | this.tick_tab_enter_spring();
                if keep_going {
                    this.schedule_anim_frame(window, cx);
                }
                cx.notify();
            });
        });
    }

    fn has_active_ime_composition(&self, window: &mut Window, cx: &mut App) -> bool {
        for input in [
            &self.blacklist_input,
            &self.ignore_regex_input,
            &self.cbx_pass_input,
            &self.vault_old_pass_input,
            &self.vault_new_pass_input,
        ] {
            if input.update(cx, |s, cx| {
                gpui_kit::EntityInputHandler::marked_text_range(s, window, cx).is_some()
            }) {
                return true;
            }
        }
        false
    }

    pub(super) fn stop_hotkey_recording(&mut self) {
        self.recording_hotkey = None;
        self.hotkey_capture_guard = None;
        self.hotkey_capture_epoch = self.hotkey_capture_epoch.wrapping_add(1);
    }

    pub(super) fn begin_hotkey_recording(
        &mut self,
        slot: HotkeySlot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.hotkey_error = None;
        if self.recording_hotkey == Some(slot) {
            self.stop_hotkey_recording();
            self.focus_self(window, cx);
            cx.notify();
            return;
        }

        self.stop_hotkey_recording();
        self.recording_hotkey = Some(slot);
        self.focus_self(window, cx);

        match start_hotkey_capture() {
            Ok(Some(guard)) => {
                self.hotkey_capture_guard = Some(guard);
                let epoch = self.hotkey_capture_epoch;
                cx.spawn(async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(20))
                            .await;
                        let keep_running = this
                            .update(cx, |view, cx| {
                                if view.hotkey_capture_epoch != epoch {
                                    return false;
                                }
                                let Some(active_slot) = view.recording_hotkey else {
                                    view.stop_hotkey_recording();
                                    return false;
                                };
                                if !is_own_process_foreground() {
                                    view.stop_hotkey_recording();
                                    cx.notify();
                                    return false;
                                }
                                let mut captured = None;
                                if let Some(guard) = view.hotkey_capture_guard.as_ref() {
                                    while let Some(ev) = guard.try_recv() {
                                        captured = Some(ev);
                                    }
                                } else {
                                    return false;
                                }
                                if let Some(ev) = captured {
                                    view.apply_captured_hotkey_event(active_slot, ev);
                                    cx.notify();
                                }
                                view.recording_hotkey.is_some()
                                    && view.hotkey_capture_guard.is_some()
                            })
                            .unwrap_or(false);
                        if !keep_running {
                            break;
                        }
                    }
                })
                .detach();
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(
                    "Windows hotkey capture hook unavailable, falling back to window keydown: {err}"
                );
            }
        }

        cx.notify();
    }

    fn apply_captured_hotkey_event(&mut self, slot: HotkeySlot, event: CapturedHotkeyEvent) {
        match event {
            CapturedHotkeyEvent::Cancelled => {
                self.stop_hotkey_recording();
                self.hotkey_error = None;
            }
            CapturedHotkeyEvent::MissingModifier => {
                self.hotkey_error =
                    Some(t!("settings.general.hotkey_err_missing_modifier").to_string());
            }
            CapturedHotkeyEvent::ReservedBlocked(spec) => {
                self.stop_hotkey_recording();
                self.hotkey_error =
                    Some(t!("settings.general.hotkey_err_reserved", hotkey = spec).to_string());
            }
            CapturedHotkeyEvent::Unsupported(raw) => {
                self.hotkey_error =
                    Some(t!("settings.general.hotkey_err_unsupported", key = raw).to_string());
            }
            CapturedHotkeyEvent::Captured(spec) => {
                self.stop_hotkey_recording();
                if is_reserved_system_hotkey(&spec) {
                    self.hotkey_error =
                        Some(t!("settings.general.hotkey_err_reserved", hotkey = spec).to_string());
                    return;
                }
                match self.runtime.update_hotkey(slot, spec) {
                    Ok(()) => {
                        self.hotkey_error = None;
                    }
                    Err(err) => {
                        self.hotkey_error = Some(
                            t!("settings.general.hotkey_err_conflict", reason = err).to_string(),
                        );
                    }
                }
            }
        }
    }

    fn handle_capture_key_down(
        &mut self,
        ev: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.has_active_ime_composition(window, cx) {
            return;
        }

        if let Some(slot) = self.recording_hotkey {
            if self.hotkey_capture_guard.is_some() {
                cx.stop_propagation();
                return;
            }
            let key = ev.keystroke.key.as_str();
            if key == "escape" {
                self.stop_hotkey_recording();
                self.hotkey_error = None;
                cx.notify();
                cx.stop_propagation();
                return;
            }
            match format_recorded_hotkey(&ev.keystroke) {
                RecordedHotkeyOutcome::IgnoreModifierOnly => {
                    cx.stop_propagation();
                }
                RecordedHotkeyOutcome::MissingModifier => {
                    self.hotkey_error =
                        Some(t!("settings.general.hotkey_err_missing_modifier").to_string());
                    cx.notify();
                    cx.stop_propagation();
                }
                RecordedHotkeyOutcome::Unsupported(raw) => {
                    self.hotkey_error =
                        Some(t!("settings.general.hotkey_err_unsupported", key = raw).to_string());
                    cx.notify();
                    cx.stop_propagation();
                }
                RecordedHotkeyOutcome::Valid(spec) => {
                    self.apply_captured_hotkey_event(slot, CapturedHotkeyEvent::Captured(spec));
                    cx.notify();
                    cx.stop_propagation();
                }
            }
            return;
        }

        if ev.keystroke.key.as_str() == "escape" {
            if self.blacklist_adding {
                self.blacklist_adding = false;
                self.ignore_regex_adding = false;
                self.ignore_regex_error = None;
                self.focus_self(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.vault_pass_changing {
                self.vault_pass_changing = false;
                self.focus_self(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            if self.cbx_pass_expanded {
                self.cbx_pass_expanded = false;
                self.focus_self(window, cx);
                cx.notify();
                cx.stop_propagation();
                return;
            }
            (self.on_close)(window, cx);
            cx.stop_propagation();
        }
    }

    fn render_header_action(
        &self,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        match self.active_tab {
            SettingsTab::General => {
                let rt_reset_hk = Rc::clone(&self.runtime);
                Some(secondary_pill(
                    "settings-reset-hotkeys",
                    t!("settings.general.reset_hotkeys").to_string(),
                    22.0,
                    false,
                    glass,
                    cx.listener(move |this, _, _, cx| {
                        this.stop_hotkey_recording();
                        this.hotkey_error = rt_reset_hk.reset_default_hotkeys().err();
                        cx.notify();
                    }),
                ))
            }
            SettingsTab::VaultPrivacy => {
                let rt_lock = Rc::clone(&self.runtime);
                Some(secondary_pill(
                    "settings-vault-lock-now",
                    t!("settings.vault_privacy.lock_all").to_string(),
                    22.0,
                    false,
                    glass,
                    cx.listener(move |_, _, _, cx| {
                        rt_lock.vault.lock();
                        rt_lock.notify_ui(crate::state::UiEvent::HistoryUpdated);
                        cx.notify();
                    }),
                ))
            }
            _ => None,
        }
    }

    fn render_sidebar(
        &self,
        cfg: &AppConfig,
        glass: &GlassTokens,
        nav_width: f32,
        lang_slot_widths: &[f32; 2],
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let ui_scale = cfg.ui_scale_factor();
        let rt_zh = Rc::clone(&self.runtime);
        let rt_en = Rc::clone(&self.runtime);
        let lang_idx = usize::from(cfg.locale == Locale::EnUs);

        div()
            .w(px(nav_width))
            .h_full()
            .flex_shrink_0()
            .rounded(px(LayoutSpec::ISLAND_RADIUS))
            .bg(glass.island_left_bg)
            .border_1()
            .border_color(glass.island_left_border)
            .py(px(11.0))
            .px(px(10.0))
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(10.0))
            // Top group: liquid back pill + brand + 6 navigation items
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(11.0))
                    // Liquid Back Pill (`‹ Back to Panel`)
                    .child(
                        div().w_full().flex().items_center().child(
                            div()
                                .id("settings-sidebar-back-pill")
                                .cursor_pointer()
                                .h(px(spx(ui_scale, 28.0)))
                                .pl(px(8.0))
                                .pr(px(11.0))
                                .rounded_full()
                                .bg(glass.back_pill_bg)
                                .border_1()
                                .border_color(glass.back_pill_border)
                                .shadow(glass.back_pill_shadow())
                                .hover(|s| {
                                    s.bg(glass.selected_row_bg)
                                        .border_color(glass.selected_row_border)
                                })
                                .active(|s| s.opacity(0.82))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if !was_blind_drag_consumed() {
                                        (this.on_close)(window, cx);
                                    }
                                }))
                                .child(app_icon(
                                    AppIcon::ChevronLeft,
                                    spx(ui_scale, 12.0),
                                    glass.accent_text,
                                ))
                                .child(
                                    div()
                                        .text_size(px(spx(ui_scale, 11.0)))
                                        .line_height(px(spx(ui_scale, 15.0)))
                                        .font_weight(ui_weight_bold())
                                        .text_color(glass.accent_text)
                                        .child(t!("settings.back_to_panel").to_string()),
                                ),
                        ),
                    )
                    // Official Brand Icon 26×26 + ClipboardX + Settings Center subtitle
                    .child(
                        div()
                            .id("settings-nav-brand-drag")
                            .pl(px(4.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(brand_app_icon(spx(ui_scale, 26.0)))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(px(spx(ui_scale, 12.5)))
                                            .line_height(px(spx(ui_scale, 17.0)))
                                            .font_weight(ui_weight_bold())
                                            .text_color(glass.text_strong)
                                            .child("ClipboardX"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(spx(ui_scale, 9.5)))
                                            .line_height(px(spx(ui_scale, 13.0)))
                                            .text_color(glass.text_muted)
                                            .child(t!("settings.center_subtitle").to_string()),
                                    ),
                            ),
                    )
                    // 6 Navigation Rows (`h=32 r=999` + `21×21` colored round icon badges)
                    .child(div().w_full().flex().flex_col().gap(px(3.0)).children(
                        SettingsTab::ALL.iter().copied().map(|tab| {
                            let active = self.active_tab == tab;
                            let show_new_badge = tab == SettingsTab::AboutUpdates
                                && self.runtime.update_status().has_actionable_update();
                            let (badge_bg, badge_fg) =
                                settings_tab_badge_colors(tab, active, glass);
                            let badge_sz = spx(ui_scale, 21.0);
                            let icon_sz = spx(ui_scale, 11.0);

                            div()
                                .id(SharedString::from(format!(
                                    "settings-nav-{}",
                                    tab.i18n_key()
                                )))
                                .cursor_pointer()
                                .w_full()
                                .h(px(spx(ui_scale, 32.0)))
                                .rounded_full()
                                .bg(if active {
                                    glass.selected_row_bg
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .border_1()
                                .border_color(if active {
                                    glass.selected_row_border
                                } else {
                                    gpui_kit::transparent_black()
                                })
                                .when(active, |el| el.shadow(glass.selected_row_shadow()))
                                .hover(|s| if active { s } else { s.bg(glass.row_hover_bg) })
                                .active(|s| s.opacity(0.86))
                                .pl(px(8.0))
                                .pr(px(10.0))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .on_mouse_down(MouseButton::Left, |_, _, _| {
                                    reset_blind_drag_click_guard();
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if !was_blind_drag_consumed() && this.active_tab != tab {
                                        this.select_tab(tab, cx);
                                    }
                                }))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .size(px(badge_sz))
                                                .flex_shrink_0()
                                                .rounded_full()
                                                .bg(badge_bg)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(app_icon(
                                                    AppIcon::for_settings_tab(tab),
                                                    icon_sz,
                                                    badge_fg,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .text_size(px(spx(ui_scale, 11.5)))
                                                .line_height(px(spx(ui_scale, 16.0)))
                                                .font_weight(if active {
                                                    ui_weight_bold()
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(if active {
                                                    glass.accent_text
                                                } else {
                                                    glass.text_body
                                                })
                                                .truncate()
                                                .child(t!(settings_nav_label_key(tab)).to_string()),
                                        ),
                                )
                                .when(show_new_badge, |el| {
                                    el.child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(5.5))
                                            .py(px(1.5))
                                            .rounded_full()
                                            .bg(glass.status_green_bg)
                                            .border(px(0.75))
                                            .border_color(glass.status_green_border)
                                            .font_family(mono_font_family())
                                            .text_size(px(8.0))
                                            .line_height(px(11.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(glass.status_green_text)
                                            .child(t!("settings.about.nav_new_badge").to_string()),
                                    )
                                })
                        }),
                    )),
            )
            // Drag spacer + Bottom Liquid Sliding Pill language switcher (`h=27 r=999`)
            .child(div().id("settings-nav-drag-spacer").flex_1().w_full())
            .child(sliding_segment_bar(
                SlidingSegmentSpec {
                    id_prefix: "lang",
                    slot_widths: lang_slot_widths,
                    track_height: 27.0,
                    pad_x: 2.0,
                    pad_y: 2.0,
                    slot_gap: 2.0,
                    font_px: 10.5,
                    monospace: false,
                    active_index: Some(lang_idx),
                },
                vec![
                    (
                        "中文".to_owned(),
                        Rc::new(cx.listener(move |this, _, win, cx| {
                            rt_zh.update_config(|c| c.locale = Locale::ZhCn);
                            this.refresh_locale_placeholders(win, cx);
                        })) as SegmentClickHandler,
                    ),
                    (
                        "EN".to_owned(),
                        Rc::new(cx.listener(move |this, _, win, cx| {
                            rt_en.update_config(|c| c.locale = Locale::EnUs);
                            this.refresh_locale_placeholders(win, cx);
                        })) as SegmentClickHandler,
                    ),
                ],
                &self.lang_pill_spring,
                glass,
            ))
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        if self.recording_hotkey.is_some() && !window.is_window_active() {
            self.stop_hotkey_recording();
        }
        let palette = self.palette.clone();
        let cfg = self.runtime.snapshot_config();
        let glass = palette.glass_for_config(&cfg);
        let nav_width = cfg.scaled_settings_nav_width();
        let lang_slot_w = ((nav_width - 20.0 - 2.0 - 2.0 - 4.0 - 2.0) * 0.5).max(48.0);
        let lang_slot_widths = [lang_slot_w, lang_slot_w];
        let content_inner_w = Self::compute_content_inner_width(&cfg, window, nav_width);

        self.sync_all_springs(&cfg, &lang_slot_widths, content_inner_w, window, cx);

        let (title, content) = match self.active_tab {
            SettingsTab::General => (
                t!("settings.nav.general").to_string(),
                self.render_general(&cfg, &palette, &glass, content_inner_w, cx),
            ),
            SettingsTab::Appearance => (
                t!("settings.nav.appearance").to_string(),
                self.render_appearance(&cfg, &palette, &glass, content_inner_w, cx),
            ),
            SettingsTab::VaultPrivacy => (
                t!("settings.nav.vault_privacy_short").to_string(),
                self.render_vault_privacy(&cfg, &palette, &glass, content_inner_w, cx),
            ),
            SettingsTab::StorageBackup => (
                t!("settings.nav.storage_backup").to_string(),
                self.render_storage_backup(&cfg, &palette, &glass, cx),
            ),
            SettingsTab::OcrPlugins => (
                t!("settings.ocr.title").to_string(),
                self.render_ocr_plugins(&cfg, &palette, &glass, cx),
            ),
            SettingsTab::AboutUpdates => (
                t!("settings.nav.about_updates_short").to_string(),
                self.render_about_updates(&cfg, &palette, &glass, cx),
            ),
        };

        let close_style = glass.liquid_close_button_style();
        let header_action = self.render_header_action(&glass, cx);
        let (enter_offset_x, enter_opacity) = self.tab_enter_offset_and_opacity();

        div()
            .id("settings-root")
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_capture_key_down))
            .size_full()
            .font_family(ui_font_family())
            .text_color(glass.text_strong)
            .p(px(10.0))
            .flex()
            .gap(px(10.0))
            .overflow_hidden()
            .child(self.render_sidebar(&cfg, &glass, nav_width, &lang_slot_widths, cx))
            // Right Floating Settings Content Island (`r=17 p=[14,18,13,18] gap=9`)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .rounded(px(LayoutSpec::ISLAND_RADIUS))
                    .bg(glass.island_right_bg)
                    .border_1()
                    .border_color(glass.island_right_border)
                    .shadow(glass.island_card_shadow())
                    .pt(px(14.0))
                    .px(px(18.0))
                    .pb(px(13.0))
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .overflow_hidden()
                    // Header bar: page title + optional page action pill + circular liquid `×`
                    .child(
                        div()
                            .w_full()
                            .h(px(26.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("settings-header-drag-title")
                                    .flex_1()
                                    .min_w_0()
                                    .text_size(px(15.5))
                                    .line_height(px(21.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when_some(header_action, |el, btn| el.child(btn))
                                    .child(
                                        div()
                                            .id("settings-back-btn")
                                            .cursor_pointer()
                                            .flex_shrink_0()
                                            .size(px(close_style.size_px))
                                            .rounded_full()
                                            .bg(close_style.bg)
                                            .border(px(0.75))
                                            .border_color(close_style.border_color)
                                            .hover(move |s| s.bg(close_style.hover_bg))
                                            .active(|s| s.opacity(0.80))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_mouse_down(MouseButton::Left, |_, _, _| {
                                                reset_blind_drag_click_guard();
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if !was_blind_drag_consumed() {
                                                    (this.on_close)(window, cx);
                                                }
                                            }))
                                            .child(app_icon(
                                                AppIcon::Close,
                                                close_style.icon_size_px,
                                                close_style.icon_color,
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("settings-content-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .child(
                                div()
                                    .w_full()
                                    .pb(px(4.0))
                                    .relative()
                                    .when(enter_offset_x.abs() > 0.01, |el| {
                                        el.left(px(enter_offset_x)).opacity(enter_opacity)
                                    })
                                    .child(content),
                            ),
                    ),
            )
    }
}

const fn hotkey_mode_index(mode: HotkeyTriggerMode) -> usize {
    match mode {
        HotkeyTriggerMode::SmartHybrid => 0,
        HotkeyTriggerMode::Toggle => 1,
        HotkeyTriggerMode::HoldToPeek => 2,
    }
}

const fn theme_mode_index(mode: ThemeMode) -> usize {
    match mode {
        ThemeMode::System => 0,
        ThemeMode::AlwaysDark => 1,
        ThemeMode::AlwaysLight => 2,
    }
}

fn settings_nav_label_key(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::General => "settings.nav.general",
        SettingsTab::Appearance => "settings.nav.appearance",
        SettingsTab::VaultPrivacy => "settings.nav.vault_privacy_short",
        SettingsTab::StorageBackup => "settings.nav.storage_backup_short",
        SettingsTab::OcrPlugins => "settings.nav.ocr_plugins",
        SettingsTab::AboutUpdates => "settings.nav.about_updates_short",
    }
}

fn settings_tab_badge_colors(tab: SettingsTab, active: bool, glass: &GlassTokens) -> (Hsla, Hsla) {
    match tab {
        SettingsTab::General => semantic_badge_colors(0x636366, active, glass),
        SettingsTab::Appearance => semantic_badge_colors(0x5856D6, active, glass),
        SettingsTab::VaultPrivacy => {
            if active {
                (glass.accent_primary, glass.accent_on_primary)
            } else {
                (
                    with_alpha(
                        glass.accent_primary,
                        if glass.is_dark { 0.24 } else { 0.14 },
                    ),
                    glass.accent_text,
                )
            }
        }
        SettingsTab::StorageBackup => semantic_badge_colors(0x34C759, active, glass),
        SettingsTab::OcrPlugins => semantic_badge_colors(0xFF9500, active, glass),
        SettingsTab::AboutUpdates => semantic_badge_colors(0x8E8E93, active, glass),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RecordedHotkeyOutcome {
    IgnoreModifierOnly,
    MissingModifier,
    Unsupported(String),
    Valid(String),
}

fn format_recorded_hotkey(ks: &gpui_kit::Keystroke) -> RecordedHotkeyOutcome {
    let raw_key = ks.key.trim();
    let lower = raw_key.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "control"
            | "ctrl"
            | "alt"
            | "option"
            | "shift"
            | "platform"
            | "cmd"
            | "super"
            | "win"
            | "capslock"
    ) {
        return RecordedHotkeyOutcome::IgnoreModifierOnly;
    }

    let is_fn_key = lower.starts_with('f')
        && lower[1..]
            .parse::<u8>()
            .is_ok_and(|n| (1..=12).contains(&n));
    let has_primary_mod = ks.modifiers.control || ks.modifiers.alt || ks.modifiers.platform;
    if !has_primary_mod && !is_fn_key {
        return RecordedHotkeyOutcome::MissingModifier;
    }

    let canonical_key = match lower.as_str() {
        "a" | "b" | "c" | "d" | "e" | "f" | "g" | "h" | "i" | "j" | "k" | "l" | "m" | "n" | "o"
        | "p" | "q" | "r" | "s" | "t" | "u" | "v" | "w" | "x" | "y" | "z" | "0" | "1" | "2"
        | "3" | "4" | "5" | "6" | "7" | "8" | "9" => raw_key.to_ascii_uppercase(),
        _ if is_fn_key => raw_key.to_ascii_uppercase(),
        "space" | " " => "Space".to_owned(),
        "tab" => "Tab".to_owned(),
        "enter" | "return" => "Enter".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "insert" => "Insert".to_owned(),
        "delete" => "Delete".to_owned(),
        "home" => "Home".to_owned(),
        "end" => "End".to_owned(),
        "pageup" => "PageUp".to_owned(),
        "pagedown" => "PageDown".to_owned(),
        "up" => "Up".to_owned(),
        "down" => "Down".to_owned(),
        "left" => "Left".to_owned(),
        "right" => "Right".to_owned(),
        "\\" | "backslash" => "\\".to_owned(),
        "`" | "backquote" => "`".to_owned(),
        "-" | "minus" => "-".to_owned(),
        "=" | "equal" => "=".to_owned(),
        "[" => "[".to_owned(),
        "]" => "]".to_owned(),
        ";" => ";".to_owned(),
        "'" => "'".to_owned(),
        "," => ",".to_owned(),
        "." => ".".to_owned(),
        "/" => "/".to_owned(),
        _ => return RecordedHotkeyOutcome::Unsupported(raw_key.to_owned()),
    };

    let mut parts = Vec::with_capacity(5);
    if ks.modifiers.control {
        parts.push("Ctrl".to_owned());
    }
    if ks.modifiers.alt {
        parts.push("Alt".to_owned());
    }
    if ks.modifiers.shift {
        parts.push("Shift".to_owned());
    }
    if ks.modifiers.platform {
        parts.push(crate::shell::policy::platform_meta_key_label().to_owned());
    }
    parts.push(canonical_key);

    let spec = parts.join("+");
    if clipboardx_platform::parse_hotkey(&spec).is_ok() {
        RecordedHotkeyOutcome::Valid(spec)
    } else {
        RecordedHotkeyOutcome::Unsupported(raw_key.to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkey_recorder_rejects_bare_letters_and_normalizes_valid_combos() {
        let bare = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers::default(),
            key: "v".to_owned(),
            key_char: Some("v".to_owned()),
        };
        assert_eq!(
            format_recorded_hotkey(&bare),
            RecordedHotkeyOutcome::MissingModifier
        );

        let mod_only = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control: true,
                ..Default::default()
            },
            key: "control".to_owned(),
            key_char: None,
        };
        assert_eq!(
            format_recorded_hotkey(&mod_only),
            RecordedHotkeyOutcome::IgnoreModifierOnly
        );

        let combo = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                control: true,
                shift: true,
                ..Default::default()
            },
            key: "\\".to_owned(),
            key_char: None,
        };
        assert_eq!(
            format_recorded_hotkey(&combo),
            RecordedHotkeyOutcome::Valid("Ctrl+Shift+\\".to_owned())
        );

        let fn_key = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers::default(),
            key: "f9".to_owned(),
            key_char: None,
        };
        assert_eq!(
            format_recorded_hotkey(&fn_key),
            RecordedHotkeyOutcome::Valid("F9".to_owned())
        );

        let unsupported = gpui_kit::Keystroke {
            modifiers: gpui_kit::Modifiers {
                alt: true,
                ..Default::default()
            },
            key: "media_play".to_owned(),
            key_char: None,
        };
        assert_eq!(
            format_recorded_hotkey(&unsupported),
            RecordedHotkeyOutcome::Unsupported("media_play".to_owned())
        );
    }

    #[test]
    fn tab_enter_spring_fluid_gentle_converges_cleanly_to_zero() {
        let mut spring = SpringState::new(TAB_ENTER_SLIDE_X, 0.0, SpringConfig::fluid_gentle());
        let mut steps = 0usize;
        while !spring.is_settled() && steps < 200 {
            spring.step(1.0 / 120.0);
            steps += 1;
        }
        assert!(spring.is_settled(), "tab entrance spring must settle");
        assert!(spring.position.abs() < 0.05);
    }
}
