use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use clipboardx_model::{
    ClipItemId, ClipKind, ClipboardPayload, FilterTab, LayoutSpec, PlatformBridge, SmartSubtype,
    VaultEntryId, VaultUnlockPolicy,
};
use clipboardx_platform::{open_external_url, reveal_file_in_os};
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Context, Focusable, FontWeight, Image, MouseButton, SharedString, Window, div, px,
};
use rust_i18n::t;

use crate::history::preview::{PreviewCallbacks, PreviewRenderProps, render_preview_card};
use crate::icons::{
    input_shield, reset_blind_drag_click_guard, selected_textarea_snippet, was_blind_drag_consumed,
};
use crate::shell::policy::primary_modifier_is_command;
use crate::theme::{GlassTokens, ThemePalette, ui_weight_bold};
use crate::vault::{VaultCallbacks, VaultPaneProps, render_vault_right_pane};

use super::{HistoryPanel, PanelRequest};

pub(super) struct RightPaneCtx<'a> {
    pub(super) vault_unlocked: bool,
    pub(super) cfg: &'a clipboardx_model::AppConfig,
    pub(super) right_pane_w: f32,
    pub(super) cached_image: Option<Arc<Image>>,
    pub(super) copied_badge: Option<&'a str>,
    pub(super) palette: &'a ThemePalette,
    pub(super) glass: &'a GlassTokens,
}

impl HistoryPanel {
    /// Clears sensitive vault editor buffers immediately when the vault is locked externally
    /// (for example via Settings → Vault & Privacy → Lock Now).
    pub fn clear_vault_editor_if_locked(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.selected_vault = None;
        self.vault_ui.clear_sensitive_editor(window, cx);
        if self.active_tab == FilterTab::Accounts {
            self.rows = Rc::from([]);
            self.total_count = 0;
            self.active_index = None;
            let cfg = self.runtime.snapshot_config();
            let stride = self.effective_row_stride(&cfg);
            self.list_state.reset_with_uniform_height(0, px(stride));
        }
        cx.notify();
    }

    pub(super) fn submit_vault_unlock_passphrase(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let pass =
            zeroize::Zeroizing::new(self.vault_ui.passphrase_input.read(cx).value().to_string());
        if pass.len() < 4 {
            self.vault_ui.unlock_key_mismatch = false;
            self.vault_ui.unlock_error = Some(t!("vault.passphrase_too_short").to_string());
            cx.notify();
            return;
        }

        let cfg = self.runtime.snapshot_config();
        let cache_trusted = crate::shell::policy::supports_trusted_vault_keyring()
            && cfg.vault_unlock_policy == VaultUnlockPolicy::TrustedDeviceNoPrompt;

        let res = if !self.runtime.vault.exists() || !self.runtime.vault.has_passphrase_envelope() {
            if self
                .runtime
                .vault
                .is_unlocked(cfg.vault_unlock_policy, cfg.vault_timeout_minutes)
            {
                self.runtime
                    .vault
                    .attach_passphrase_while_unlocked(pass.as_bytes())
            } else {
                self.runtime
                    .vault
                    .init_with_passphrase(pass.as_bytes(), cache_trusted)
            }
        } else {
            self.runtime
                .vault
                .unlock_with_passphrase(pass.as_bytes(), cache_trusted)
        };

        match res {
            Ok(()) => {
                self.vault_ui.unlock_error = None;
                self.vault_ui.unlock_key_mismatch = false;
                self.vault_ui
                    .passphrase_input
                    .update(cx, |s, cx| s.set_value("", window, cx));
                self.focus_panel_host(window, cx);
                self.refresh_items(cx);
            }
            Err(err) => {
                let msg = err.to_string();
                tracing::warn!(error = %msg, "vault passphrase unlock failed");
                let is_mismatch = msg.contains("verify vault.db key failed")
                    || msg.contains("unlock encrypted vault.db failed");
                self.vault_ui.unlock_key_mismatch = is_mismatch;
                self.vault_ui.unlock_error = Some(if is_mismatch {
                    t!("vault.key_mismatch").to_string()
                } else {
                    t!("vault.wrong_passphrase").to_string()
                });
                cx.notify();
            }
        }
    }

    pub(super) fn save_vault_editor(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        let draft = self.vault_ui.read_draft(cx);
        if draft.title.trim().is_empty() || draft.username.trim().is_empty() {
            self.vault_ui.editor_error = Some(format!(
                "{} / {}",
                t!("vault.title_label"),
                t!("vault.username_label")
            ));
            cx.notify();
            return;
        }

        let res = if let Some(id) = self.vault_ui.editing_id {
            self.runtime.vault.update_entry(id, &draft)
        } else {
            self.runtime.vault.create_entry(&draft).map(|_| ())
        };

        match res {
            Ok(()) => {
                self.vault_ui.editor_open = false;
                self.vault_ui.editing_id = None;
                self.vault_ui.editor_error = None;
                self.focus_panel_host(window, cx);
                self.refresh_items(cx);
            }
            Err(err) => {
                self.vault_ui.editor_error = Some(err.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn build_right_pane(
        &self,
        ctx: RightPaneCtx<'_>,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let RightPaneCtx {
            vault_unlocked,
            cfg,
            right_pane_w,
            cached_image,
            copied_badge,
            palette,
            glass,
        } = ctx;
        if self.content_editing_id.is_some() {
            return self.render_content_editor_card(palette, glass, cx);
        }

        if let Some(target_item_id) = self.alias_editing_id.or(self.group_editing_id) {
            return self.render_note_and_group_card(target_item_id, palette, glass, window, cx);
        }

        let is_vault_context = self.active_tab == FilterTab::Accounts
            || self.vault_ui.editor_open
            || self.selected_vault.is_some();

        if is_vault_context {
            let weak_unlock = cx.weak_entity();
            let weak_trusted = cx.weak_entity();
            let weak_reset = cx.weak_entity();
            let weak_lock = cx.weak_entity();
            let weak_reveal = cx.weak_entity();
            let weak_submit = cx.weak_entity();
            let weak_edit = cx.weak_entity();
            let weak_del = cx.weak_entity();
            let weak_save = cx.weak_entity();
            let weak_cancel = cx.weak_entity();
            let weak_ed_sub = cx.weak_entity();
            let rt_autofill = Rc::clone(&self.runtime);
            let req_hide = Rc::clone(&self.on_request);

            let callbacks = VaultCallbacks {
                on_unlock_passphrase: Rc::new(move |window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_unlock.update(cx, |p, cx| {
                        p.submit_vault_unlock_passphrase(window, cx);
                    });
                }),
                on_unlock_trusted: Rc::new(move |window, cx| {
                    if was_blind_drag_consumed()
                        || !crate::shell::policy::supports_trusted_vault_keyring()
                    {
                        return;
                    }
                    let _ = weak_trusted.update(cx, |p, cx| {
                        p.runtime.update_config(|c| {
                            c.vault_unlock_policy = VaultUnlockPolicy::TrustedDeviceNoPrompt
                        });
                        match p
                            .runtime
                            .vault
                            .try_unlock_trusted(VaultUnlockPolicy::TrustedDeviceNoPrompt)
                        {
                            Ok(true) => {
                                p.vault_ui.unlock_error = None;
                                p.vault_ui.unlock_key_mismatch = false;
                                p.focus_panel_host(window, cx);
                                p.refresh_items(cx);
                            }
                            Ok(false) => {
                                p.vault_has_passphrase = p.runtime.vault.has_passphrase_envelope();
                                p.vault_ui.unlock_key_mismatch = !p.vault_has_passphrase;
                                p.vault_ui.unlock_error = Some(if p.vault_ui.unlock_key_mismatch {
                                    t!("vault.key_mismatch").to_string()
                                } else {
                                    t!("vault.unlock_hint").to_string()
                                });
                                cx.notify();
                            }
                            Err(err) => {
                                let msg = err.to_string();
                                tracing::warn!(error = %msg, "trusted vault unlock failed");
                                p.vault_ui.unlock_key_mismatch = true;
                                p.vault_ui.unlock_error =
                                    Some(t!("vault.key_mismatch").to_string());
                                cx.notify();
                            }
                        }
                    });
                }),
                on_reset_vault: Rc::new(move |window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_reset.update(cx, |p, cx| {
                        if let Err(err) = p.runtime.vault.reset_vault() {
                            tracing::warn!(error = %err, "vault reset failed");
                            p.vault_ui.unlock_error = Some(err.to_string());
                            cx.notify();
                            return;
                        }
                        p.vault_ui.unlock_error = None;
                        p.vault_ui.unlock_key_mismatch = false;
                        p.vault_ui
                            .passphrase_input
                            .update(cx, |s, cx| s.set_value("", window, cx));
                        p.refresh_items(cx);
                    });
                }),
                on_lock: Rc::new(move |window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_lock.update(cx, |p, cx| {
                        p.runtime.vault.lock();
                        p.selected_vault = None;
                        p.vault_ui.clear_sensitive_editor(window, cx);
                        p.refresh_items(cx);
                    });
                }),
                on_autofill: Rc::new(move |entry, action| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    rt_autofill.execute_vault_autofill(entry, action);
                    req_hide(PanelRequest::AfterPaste);
                }),
                on_toggle_reveal: Rc::new(move |cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_reveal.update(cx, |p, cx| {
                        p.vault_ui.reveal_password = !p.vault_ui.reveal_password;
                        cx.notify();
                    });
                }),
                on_toggle_entry_submit: Rc::new(move |id: VaultEntryId, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_submit.update(cx, |p, cx| {
                        let _ = p.runtime.vault.toggle_auto_submit(id);
                        p.refresh_items(cx);
                    });
                }),
                on_edit_entry: Rc::new(move |entry, window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_edit.update(cx, |p, cx| {
                        p.vault_ui.open_edit(&entry, window, cx);
                        cx.notify();
                    });
                }),
                on_delete_entry: Rc::new(move |id, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_del.update(cx, |p, cx| {
                        if p.vault_ui.confirm_delete_id == Some(id) {
                            p.vault_ui.confirm_delete_id = None;
                            p.vault_delete_confirm_task = None;
                            let _ = p.runtime.vault.delete_entry(id);
                            p.refresh_items(cx);
                        } else {
                            p.vault_ui.confirm_delete_id = Some(id);
                            cx.notify();
                            p.vault_delete_confirm_task = Some(cx.spawn(async move |this, cx| {
                                cx.background_executor().timer(Duration::from_secs(3)).await;
                                let _ = this.update(cx, |panel, cx| {
                                    if panel.vault_ui.confirm_delete_id == Some(id) {
                                        panel.vault_ui.confirm_delete_id = None;
                                        cx.notify();
                                    }
                                });
                            }));
                        }
                    });
                }),
                on_save_editor: Rc::new(move |window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_save.update(cx, |p, cx| {
                        p.save_vault_editor(window, cx);
                    });
                }),
                on_cancel_editor: Rc::new(move |cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_cancel.update(cx, |p, cx| {
                        p.vault_ui.editor_open = false;
                        cx.notify();
                    });
                }),
                on_toggle_editor_submit: Rc::new(move |cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_ed_sub.update(cx, |p, cx| {
                        p.vault_ui.editor_auto_submit = !p.vault_ui.editor_auto_submit;
                        cx.notify();
                    });
                }),
                on_toggle_passphrase_mask: Rc::new({
                    let weak_pm = cx.weak_entity();
                    move |window, cx| {
                        if was_blind_drag_consumed() {
                            return;
                        }
                        let _ = weak_pm.update(cx, |p, cx| {
                            p.vault_ui.toggle_passphrase_mask(window, cx);
                            cx.notify();
                        });
                    }
                }),
                on_toggle_editor_pass_mask: Rc::new({
                    let weak_em = cx.weak_entity();
                    move |window, cx| {
                        if was_blind_drag_consumed() {
                            return;
                        }
                        let _ = weak_em.update(cx, |p, cx| {
                            p.vault_ui.toggle_editor_pass_mask(window, cx);
                            cx.notify();
                        });
                    }
                }),
                on_generate_password: Rc::new({
                    let weak_gen = cx.weak_entity();
                    move |window, cx| {
                        if was_blind_drag_consumed() {
                            return;
                        }
                        let _ = weak_gen.update(cx, |p, cx| {
                            p.vault_ui.fill_generated_password(window, cx);
                            cx.notify();
                        });
                    }
                }),
            };

            let editor_password_snapshot = self.vault_ui.pass_input.read(cx).value().to_string();
            return render_vault_right_pane(
                VaultPaneProps {
                    vault_unlocked,
                    vault_initialized: self.vault_initialized,
                    has_passphrase: self.vault_has_passphrase,
                    policy: cfg.vault_unlock_policy,
                    supports_trusted_keyring: crate::shell::policy::supports_trusted_vault_keyring(
                    ),
                    selected_entry: self.selected_vault.as_ref(),
                    editor_password_value: &editor_password_snapshot,
                },
                &self.vault_ui,
                palette,
                &callbacks,
            );
        }

        let runtime_copy = Rc::clone(&self.runtime);
        let on_req_copy = Rc::clone(&self.on_request);
        let runtime_snippet = Rc::clone(&self.runtime);
        let runtime_ocr = Rc::clone(&self.runtime);
        let runtime_pin = Rc::clone(&self.runtime);
        let weak_del = cx.weak_entity();
        let weak_snippet = cx.weak_entity();
        let weak_save_img = cx.weak_entity();
        let weak_alias = cx.weak_entity();
        let weak_group = cx.weak_entity();
        let weak_scale = cx.weak_entity();

        let group_name = self.selected_item.as_ref().and_then(|item| {
            item.summary.group_id.and_then(|gid| {
                self.groups
                    .iter()
                    .find(|g| g.id == gid)
                    .map(|g| g.name.as_str())
            })
        });

        let callbacks = PreviewCallbacks {
            on_copy: Rc::new(move |id, plain| {
                if was_blind_drag_consumed() {
                    return;
                }
                let res = if plain {
                    runtime_copy.execute_paste_with_mode(id, true, false)
                } else {
                    runtime_copy.execute_paste(id, false, false)
                };
                if let Err(err) = res {
                    tracing::warn!(error = %err, "preview paste action failed");
                }
                (on_req_copy)(PanelRequest::AfterPaste);
            }),
            on_copy_snippet: Rc::new(move |key, text, cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let payload = ClipboardPayload::Text { plain: text };
                let _ =
                    PlatformBridge::write_clipboard(runtime_snippet.platform.as_ref(), &payload);
                let _ = weak_snippet.update(cx, |panel, cx| {
                    panel.record_copied_feedback(key.to_string(), cx);
                });
            }),
            on_open_url: Rc::new(|url| {
                if was_blind_drag_consumed() {
                    return;
                }
                if let Err(err) = open_external_url(&url) {
                    tracing::warn!(error = %err, "open external URL failed");
                }
            }),
            on_reveal_file: Rc::new(|path| {
                if was_blind_drag_consumed() {
                    return;
                }
                if let Err(err) = reveal_file_in_os(&path) {
                    tracing::warn!(error = %err, "reveal file in OS failed");
                }
            }),
            on_save_image: Rc::new(move |id, cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = weak_save_img.update(cx, |panel, cx| {
                    panel.save_image_to_disk(id, cx);
                });
            }),
            on_toggle_image_scale: Rc::new(move |cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = weak_scale.update(cx, |p, cx| {
                    p.image_actual_size = !p.image_actual_size;
                    cx.notify();
                });
            }),
            on_run_ocr: Rc::new(move |id| {
                if was_blind_drag_consumed() {
                    return;
                }
                runtime_ocr.trigger_ocr_now(id);
            }),
            on_toggle_pin: Rc::new(move |id| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = runtime_pin.service.toggle_pin(id);
                runtime_pin.notify_ui(crate::state::UiEvent::HistoryUpdated);
            }),
            on_pin_to_screen: Rc::new({
                let on_req_pin_screen = Rc::clone(&self.on_request);
                move |id| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    (on_req_pin_screen)(PanelRequest::PinToScreen(id));
                }
            }),
            on_edit_alias: Rc::new(move |window, cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = weak_alias.update(cx, |p, cx| {
                    p.begin_alias_edit(window, cx);
                });
            }),
            on_edit_group: Rc::new(move |window, cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = weak_group.update(cx, |p, cx| {
                    p.begin_group_edit(window, cx);
                });
            }),
            on_edit_content: Rc::new({
                let weak_content = cx.weak_entity();
                move |window, cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_content.update(cx, |p, cx| {
                        p.begin_content_edit(window, cx);
                    });
                }
            }),
            on_delete: Rc::new(move |id, cx| {
                if was_blind_drag_consumed() {
                    return;
                }
                let _ = weak_del.update(cx, |panel, cx| {
                    panel.delete_clip_with_undo(id, cx);
                });
            }),
            on_toggle_reveal_sensitive: Rc::new({
                let weak_rev = cx.weak_entity();
                move |cx| {
                    if was_blind_drag_consumed() {
                        return;
                    }
                    let _ = weak_rev.update(cx, |panel, cx| {
                        if let Some(id) = panel.selected_item.as_ref().map(|it| it.summary.id) {
                            if panel.revealed_sensitive_id == Some(id) {
                                panel.revealed_sensitive_id = None;
                            } else {
                                panel.revealed_sensitive_id = Some(id);
                            }
                            cx.notify();
                        }
                    });
                }
            }),
        };

        let active_ocr_tag = self.runtime.active_ocr_short_name();
        let ocr_running = self
            .selected_item
            .as_ref()
            .is_some_and(|it| self.runtime.is_ocr_running(it.summary.id));

        let selected_snippet = selected_textarea_snippet(&self.preview_textarea, cx);
        let reveal_sensitive = self
            .selected_item
            .as_ref()
            .is_some_and(|it| self.revealed_sensitive_id == Some(it.summary.id));
        let ui_scale = cfg.ui_scale_factor();
        let right_pane_logical_w = (right_pane_w / ui_scale.max(0.5)).max(200.0);
        render_preview_card(
            PreviewRenderProps {
                item: self.selected_item.as_ref(),
                prepared: self.prepared_preview.as_ref(),
                has_items: !self.rows.is_empty(),
                image_preview: cached_image,
                image_actual_size: self.image_actual_size,
                group_name,
                copied_badge,
                native_ocr_tag: &active_ocr_tag,
                ocr_engine_available: self.runtime.has_available_ocr_engine(),
                ocr_running,
                search_query: &self.search_query,
                ui_scale,
                right_pane_logical_w,
                selectable_textarea: Some(&self.preview_textarea),
                selected_snippet,
                mask_sensitive: cfg.mask_sensitive_preview,
                reveal_sensitive,
                glass,
            },
            palette,
            &callbacks,
        )
    }

    /// Renders the unified note (alias) and group management card inside the right glass island.
    pub(super) fn render_note_and_group_card(
        &self,
        target_item_id: ClipItemId,
        palette: &ThemePalette,
        glass: &GlassTokens,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let target_summary = self
            .rows
            .iter()
            .find_map(|row| match row {
                super::RowEntry::Clip(summary) if summary.id == target_item_id => Some(summary),
                _ => None,
            })
            .or_else(|| {
                self.selected_item
                    .as_ref()
                    .filter(|it| it.summary.id == target_item_id)
                    .map(|it| &it.summary)
            });
        let current_gid = target_summary.and_then(|summary| summary.group_id);
        let (ctx_tag, ctx_bg, ctx_fg, ctx_preview) = target_summary
            .map(|summary| {
                let (tag, bg, fg) = match summary.kind {
                    ClipKind::Image => ("IMG", palette.accent_purple_soft, palette.accent_purple),
                    ClipKind::Files => ("FILE", glass.recessed_track_bg, glass.text_secondary),
                    ClipKind::Text | ClipKind::RichText => match summary.subtype {
                        SmartSubtype::Json => {
                            ("JSON", palette.accent_green_soft, palette.accent_green)
                        }
                        SmartSubtype::Code => {
                            ("CODE", palette.accent_purple_soft, palette.accent_purple)
                        }
                        SmartSubtype::Url => ("URL", glass.accent_soft_bg, glass.accent_text),
                        SmartSubtype::Jwt => {
                            ("JWT", palette.accent_amber_soft, palette.accent_amber)
                        }
                        SmartSubtype::Color => ("CLR", glass.accent_soft_bg, glass.accent_text),
                        _ => ("TXT", glass.recessed_track_bg, glass.text_secondary),
                    },
                };
                (tag, bg, fg, summary.preview_text.clone())
            })
            .unwrap_or((
                "TXT",
                glass.recessed_track_bg,
                glass.text_secondary,
                String::new(),
            ));

        let alias_len = self.alias_input.read(cx).value().chars().count();
        let alias_focused = self
            .alias_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let group_focused = self
            .group_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        let group_count = self.groups.len();
        let save_shortcut = if primary_modifier_is_command() {
            format!("⌘S {}", t!("preview.alias_save"))
        } else {
            format!("Ctrl+S {}", t!("preview.alias_save"))
        };

        let mut group_chips = div().w_full().flex().flex_wrap().gap(px(6.0)).child({
            let active = current_gid.is_none();
            div()
                .id("group-chip-none")
                .cursor_pointer()
                .h(px(23.0))
                .px(px(10.0))
                .rounded_full()
                .bg(if active {
                    glass.accent_soft_bg
                } else {
                    glass.recessed_track_bg
                })
                .border_1()
                .border_color(if active {
                    glass.accent_soft_border
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(|s| if active { s } else { s.bg(glass.row_hover_bg) })
                .flex()
                .items_center()
                .text_size(px(10.5))
                .line_height(px(14.0))
                .font_weight(if active {
                    ui_weight_bold()
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    glass.accent_text
                } else {
                    glass.text_secondary
                })
                .on_mouse_down(MouseButton::Left, |_, _, _| {
                    reset_blind_drag_click_guard();
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    if !was_blind_drag_consumed() {
                        this.assign_item_group(target_item_id, None, cx);
                    }
                }))
                .child(t!("groups.ungrouped").to_string())
        });

        for g in &self.groups {
            let gid = g.id;
            let active = current_gid == Some(gid);
            group_chips = group_chips.child(
                div()
                    .id(SharedString::from(format!("group-chip-{}", gid.0)))
                    .cursor_pointer()
                    .h(px(23.0))
                    .px(px(10.0))
                    .rounded_full()
                    .bg(if active {
                        glass.accent_soft_bg
                    } else {
                        glass.recessed_track_bg
                    })
                    .border_1()
                    .border_color(if active {
                        glass.accent_soft_border
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .hover(|s| if active { s } else { s.bg(glass.row_hover_bg) })
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(10.5))
                    .line_height(px(14.0))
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
                    .on_mouse_down(MouseButton::Left, |_, _, _| {
                        reset_blind_drag_click_guard();
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !was_blind_drag_consumed() {
                            this.assign_item_group(target_item_id, Some(gid), cx);
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.delete_custom_group(gid, cx);
                        }),
                    )
                    .when(active, |el| {
                        el.child(div().size(px(5.5)).rounded_full().bg(glass.accent_primary))
                    })
                    .child(g.name.clone()),
            );
        }

        div()
            .size_full()
            .rounded(px(LayoutSpec::ISLAND_RADIUS))
            .bg(glass.island_right_bg)
            .border_1()
            .border_color(glass.island_right_border)
            .shadow(glass.island_card_shadow())
            .pt(px(13.0))
            .px(px(16.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().size(px(7.0)).rounded_full().bg(glass.accent_primary))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(17.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .child(t!("preview.note_edit_title").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(14.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.accent_primary)
                                    .child(save_shortcut),
                            )
                            .child(
                                div()
                                    .id("note-group-esc-btn")
                                    .cursor_pointer()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .hover(|s| s.text_color(glass.text_strong))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.close_note_and_group_editor(win, cx);
                                        }
                                    }))
                                    .child(t!("vault.esc_cancel").to_string()),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(px(LayoutSpec::CARD_RADIUS - 2.0))
                    .bg(glass.card_bg_subtle)
                    .border_1()
                    .border_color(glass.hairline_border)
                    .px(px(10.0))
                    .py(px(6.0))
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded_full()
                            .bg(ctx_bg)
                            .font_family(crate::theme::mono_font_family())
                            .text_size(px(9.0))
                            .line_height(px(12.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(ctx_fg)
                            .child(ctx_tag),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(10.5))
                            .line_height(px(14.0))
                            .text_color(glass.text_secondary)
                            .truncate()
                            .child(ctx_preview),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(5.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_secondary)
                                    .child(t!("preview.alias").to_string()),
                            )
                            .child(
                                div()
                                    .id("alias-clear-btn")
                                    .cursor_pointer()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .hover(|s| s.text_color(glass.text_strong))
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        this.alias_input
                                            .update(cx, |s, cx| s.set_value("", win, cx));
                                        cx.notify();
                                    }))
                                    .child(t!("settings.appearance.custom_reset").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(34.0))
                            .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                            .bg(if alias_focused {
                                glass.search_bg_focused
                            } else {
                                glass.search_bg
                            })
                            .border_1()
                            .border_color(if alias_focused {
                                glass.search_border_focused
                            } else {
                                glass.search_border
                            })
                            .shadow(glass.search_capsule_shadow(alias_focused))
                            .px(px(11.0))
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .child(input_shield(
                                        "alias-input-shield",
                                        Input::new(&self.alias_input)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .text_size(px(12.0))
                                            .into_any_element(),
                                    )),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(crate::theme::mono_font_family())
                                    .text_size(px(9.5))
                                    .text_color(glass.text_muted)
                                    .child(format!("{alias_len}/40")),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_secondary)
                                    .child(t!("preview.group_short").to_string()),
                            )
                            .child(
                                div()
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .text_color(glass.text_muted)
                                    .child(
                                        t!("search.count_items", count = group_count).to_string(),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .id("group-chips-scroll")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(group_chips),
                    )
                    .child(
                        div()
                            .w_full()
                            .h(px(32.0))
                            .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                            .bg(if group_focused {
                                glass.search_bg_focused
                            } else {
                                glass.card_bg
                            })
                            .border_1()
                            .border_color(if group_focused {
                                glass.search_border_focused
                            } else {
                                glass.hairline_border_strong
                            })
                            .pl(px(11.0))
                            .pr(px(5.0))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .text_size(px(12.0))
                                    .line_height(px(16.0))
                                    .child(input_shield(
                                        "group-input-shield",
                                        Input::new(&self.group_input)
                                            .appearance(false)
                                            .bordered(false)
                                            .focus_bordered(false)
                                            .text_size(px(12.0))
                                            .into_any_element(),
                                    )),
                            )
                            .child(
                                div()
                                    .id("group-create-btn")
                                    .cursor_pointer()
                                    .flex_shrink_0()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(glass.accent_soft_bg)
                                    .hover(|s| s.bg(glass.row_hover_bg))
                                    .text_size(px(10.0))
                                    .line_height(px(13.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.accent_text)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.commit_group_create(win, cx);
                                        }
                                    }))
                                    .child(t!("preview.add_tag").to_string()),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("alias-cancel-btn")
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(13.0))
                            .rounded_full()
                            .bg(glass.recessed_track_bg)
                            .hover(|s| s.bg(glass.row_hover_bg))
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.text_secondary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.close_note_and_group_editor(win, cx);
                                }
                            }))
                            .child(t!("vault.cancel_btn").to_string()),
                    )
                    .child(
                        div()
                            .id("alias-save-btn")
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(15.0))
                            .rounded_full()
                            .bg(glass.primary_cta_bg())
                            .border_1()
                            .border_color(glass.cta_border)
                            .shadow(glass.primary_cta_compact_shadow())
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.commit_alias_edit(win, cx);
                                }
                            }))
                            .child(t!("preview.save_changes").to_string()),
                    ),
            )
            .into_any_element()
    }

    /// Renders the inline multi-line text/code content editor inside the right glass island.
    pub(super) fn render_content_editor_card(
        &self,
        palette: &ThemePalette,
        glass: &GlassTokens,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let current_val = self.content_input.read(cx).value();
        let line_count = current_val.lines().count().max(1);
        let char_count = current_val.chars().count();
        let (kind_badge, badge_bg, badge_fg) = self
            .selected_item
            .as_ref()
            .map(|it| match it.summary.subtype {
                SmartSubtype::Json => ("JSON", palette.accent_green_soft, palette.accent_green),
                SmartSubtype::Code => ("CODE", palette.accent_purple_soft, palette.accent_purple),
                SmartSubtype::Url => ("URL", glass.accent_soft_bg, glass.accent_text),
                _ => ("TEXT", glass.recessed_track_bg, glass.text_secondary),
            })
            .unwrap_or(("TEXT", glass.recessed_track_bg, glass.text_secondary));

        let save_shortcut = if primary_modifier_is_command() {
            format!("⌘S {}", t!("preview.alias_save"))
        } else {
            format!("Ctrl+S {}", t!("preview.alias_save"))
        };

        div()
            .size_full()
            .rounded(px(LayoutSpec::ISLAND_RADIUS))
            .bg(glass.island_right_bg)
            .border_1()
            .border_color(glass.island_right_border)
            .shadow(glass.island_card_shadow())
            .pt(px(13.0))
            .px(px(16.0))
            .pb(px(12.0))
            .flex()
            .flex_col()
            .gap(px(9.0))
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().size(px(7.0)).rounded_full().bg(palette.accent_green))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .line_height(px(17.0))
                                    .font_weight(ui_weight_bold())
                                    .text_color(glass.text_strong)
                                    .child(t!("editor.title").to_string()),
                            )
                            .child(
                                div()
                                    .px(px(7.0))
                                    .py(px(2.0))
                                    .rounded_full()
                                    .bg(badge_bg)
                                    .font_family(crate::theme::mono_font_family())
                                    .text_size(px(9.0))
                                    .line_height(px(12.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(badge_fg)
                                    .child(kind_badge),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .id("content-edit-format-btn")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(glass.recessed_track_bg)
                                    .hover(|s| s.bg(glass.row_hover_bg))
                                    .text_size(px(9.5))
                                    .line_height(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.format_content_editor(win, cx);
                                        }
                                    }))
                                    .child(t!("editor.format").to_string()),
                            )
                            .child(
                                div()
                                    .id("content-edit-trim-btn")
                                    .cursor_pointer()
                                    .px(px(9.0))
                                    .py(px(3.0))
                                    .rounded_full()
                                    .bg(glass.recessed_track_bg)
                                    .hover(|s| s.bg(glass.row_hover_bg))
                                    .text_size(px(9.5))
                                    .line_height(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.trim_content_editor(win, cx);
                                        }
                                    }))
                                    .child(t!("editor.trim").to_string()),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .rounded(px(LayoutSpec::SUBCARD_RADIUS))
                    .bg(glass.search_bg_focused)
                    .border_1()
                    .border_color(glass.search_border_focused)
                    .shadow(glass.search_capsule_shadow(true))
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .px(px(12.0))
                            .py(px(10.0))
                            .font_family(crate::theme::mono_font_family())
                            .text_size(px(11.0))
                            .child(input_shield(
                                "content-editor-shield",
                                Textarea::new(&self.content_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .h_full()
                                    .into_any_element(),
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(2.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(glass.accent_text)
                            .child(
                                t!("editor.status", lines = line_count, chars = char_count)
                                    .to_string(),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(10.0))
                            .line_height(px(13.0))
                            .text_color(glass.text_muted)
                            .child(format!(
                                "{} · {}",
                                save_shortcut,
                                t!("editor.shortcut_hint")
                            )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id("content-edit-cancel")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(12.0))
                                    .rounded_full()
                                    .bg(glass.recessed_track_bg)
                                    .hover(|s| s.bg(glass.row_hover_bg))
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_secondary)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.close_content_editor(win, cx);
                                        }
                                    }))
                                    .child(t!("vault.cancel_btn").to_string()),
                            )
                            .child(
                                div()
                                    .id("content-edit-save-new")
                                    .cursor_pointer()
                                    .h(px(27.0))
                                    .px(px(12.0))
                                    .rounded_full()
                                    .bg(glass.card_bg)
                                    .border_1()
                                    .border_color(glass.hairline_border_strong)
                                    .hover(|s| s.bg(glass.row_hover_bg))
                                    .flex()
                                    .items_center()
                                    .text_size(px(11.0))
                                    .line_height(px(15.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(glass.text_body)
                                    .on_click(cx.listener(|this, _, win, cx| {
                                        if !was_blind_drag_consumed() {
                                            this.save_content_edit(true, false, win, cx);
                                        }
                                    }))
                                    .child(t!("preview.save_as_new").to_string()),
                            ),
                    )
                    .child(
                        div()
                            .id("content-edit-save-paste")
                            .cursor_pointer()
                            .h(px(27.0))
                            .px(px(15.0))
                            .rounded_full()
                            .bg(glass.primary_cta_bg())
                            .border_1()
                            .border_color(glass.cta_border)
                            .shadow(glass.primary_cta_compact_shadow())
                            .flex()
                            .items_center()
                            .text_size(px(11.0))
                            .line_height(px(15.0))
                            .font_weight(ui_weight_bold())
                            .text_color(glass.accent_on_primary)
                            .on_click(cx.listener(|this, _, win, cx| {
                                if !was_blind_drag_consumed() {
                                    this.save_content_edit(false, true, win, cx);
                                }
                            }))
                            .child(t!("preview.save_and_paste").to_string()),
                    ),
            )
            .into_any_element()
    }
}
