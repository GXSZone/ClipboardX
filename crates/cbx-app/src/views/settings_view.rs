//! Settings view (left navigation sidebar + 6 detail pages) scaling uniformly via [`UiScale`]
//! across 100%..=140%, including the one-click history purge (keeping favorites and accounts).

use cbx_model::{
    AppConfig, Locale, OcrCapabilitySnapshot, PasteActionMode, SettingsTab, ThemeId, ThemeMode,
};
use cbx_ui_primitives::{
    AppIcon, ClickCallback, GlassTokens, ToggleMotion, UiScale, close_circle_button,
    danger_action_button, divided_card, glass_card, keycap_badge, render_brand_mark, render_icon,
    secondary_pill_button, section_header, segmented_control, setting_row, status_capsule,
    toggle_switch, ui_weight_bold,
};
use gpui_kit::prelude::*;
use gpui_kit::{AnyElement, App, FontWeight, SharedString, Window, div, px};

use crate::i18n::CopyBook;

/// Mutation callback invoked whenever a setting changes.
pub type ConfigMutator =
    Box<dyn Fn(Box<dyn FnOnce(&mut AppConfig)>, &mut Window, &mut App) + 'static>;
/// Callback invoked when the user switches the active settings tab.
pub type TabSelectCallback = Box<dyn Fn(SettingsTab, &mut Window, &mut App) + 'static>;

/// Complete parameter bundle for rendering the unified scaled settings surface.
pub struct SettingsViewParams<'a> {
    pub active_tab: SettingsTab,
    pub config: &'a AppConfig,
    pub ocr_capability: &'a OcrCapabilitySnapshot,
    pub status_banner: Option<&'a str>,
    pub copy: CopyBook,
    pub glass: &'a GlassTokens,
    pub scale: UiScale,
    pub prefer_semibold: bool,
    pub on_select_tab: TabSelectCallback,
    pub on_close: ClickCallback,
    pub on_mutate_config: std::rc::Rc<ConfigMutator>,
    pub on_request_quick_clear: ClickCallback,
}

/// Renders the entire settings view where both the left navigation sidebar and every right-hand
/// detail card, heading, font, and control scale synchronously with `params.scale`.
pub fn render_settings_view(params: SettingsViewParams<'_>) -> AnyElement {
    let SettingsViewParams {
        active_tab,
        config,
        ocr_capability,
        status_banner,
        copy,
        glass,
        scale,
        prefer_semibold,
        on_select_tab,
        on_close,
        on_mutate_config,
        on_request_quick_clear,
    } = params;

    let sidebar_w = scale.dim(196.0);
    let mut nav_col = div().w_full().flex().flex_col().gap(scale.px(3.0));
    let on_select = std::rc::Rc::new(on_select_tab);

    for tab in SettingsTab::ALL {
        let is_active = *tab == active_tab;
        let select_cb = std::rc::Rc::clone(&on_select);
        let tab_val = *tab;
        let hover_bg = glass.row_hover_bg;

        nav_col = nav_col.child(
            div()
                .id(("settings-nav", tab_val as usize))
                .w_full()
                .h(scale.px(34.0))
                .px(scale.px(10.0))
                .rounded(scale.radius(9.0))
                .bg(if is_active {
                    glass.accent_soft_bg
                } else {
                    gpui_kit::transparent_black()
                })
                .hover(move |s| if is_active { s } else { s.bg(hover_bg) })
                .flex()
                .items_center()
                .gap(scale.px(8.0))
                .cursor_pointer()
                .on_click(move |_, win, cx| select_cb(tab_val, win, cx))
                .child(render_icon(
                    AppIcon::for_settings_tab(tab_val),
                    scale.px(14.5),
                    if is_active {
                        glass.accent_text
                    } else {
                        glass.text_secondary
                    },
                ))
                .child(
                    div()
                        .text_size(scale.font(12.5))
                        .line_height(scale.px(17.0))
                        .font_weight(if is_active {
                            ui_weight_bold(prefer_semibold)
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if is_active {
                            glass.accent_text
                        } else {
                            glass.text_body
                        })
                        .child(copy.settings_tab(tab_val)),
                ),
        );
    }

    let mutate_zh = std::rc::Rc::clone(&on_mutate_config);
    let mutate_en = std::rc::Rc::clone(&on_mutate_config);
    let lang_switcher = segmented_control(
        "settings-lang",
        vec![
            (
                SharedString::from("中文"),
                config.locale == Locale::ZhCn,
                Box::new(move |_, win, cx| {
                    mutate_zh(Box::new(|c| c.locale = Locale::ZhCn), win, cx);
                }),
            ),
            (
                SharedString::from("EN"),
                config.locale == Locale::EnUs,
                Box::new(move |_, win, cx| {
                    mutate_en(Box::new(|c| c.locale = Locale::EnUs), win, cx);
                }),
            ),
        ],
        glass,
        scale,
        prefer_semibold,
    );

    let sidebar = div()
        .w(px(sidebar_w))
        .h_full()
        .flex_shrink_0()
        .p(scale.px(12.0))
        .rounded(scale.radius(14.0))
        .bg(glass.island_left_bg)
        .border(px(0.75))
        .border_color(glass.island_left_border)
        .flex()
        .flex_col()
        .justify_between()
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(scale.px(12.0))
                .child(
                    div()
                        .w_full()
                        .px(scale.px(6.0))
                        .py(scale.px(4.0))
                        .flex()
                        .items_center()
                        .gap(scale.px(8.0))
                        .child(render_brand_mark(scale.px(24.0), scale.radius(6.0)))
                        .child(
                            div()
                                .text_size(scale.font(14.0))
                                .font_weight(ui_weight_bold(prefer_semibold))
                                .text_color(glass.text_strong)
                                .child("ClipboardX"),
                        ),
                )
                .child(nav_col),
        )
        .child(lang_switcher);

    let detail_body = match active_tab {
        SettingsTab::General => render_general_page(
            config,
            copy,
            glass,
            scale,
            prefer_semibold,
            std::rc::Rc::clone(&on_mutate_config),
        ),
        SettingsTab::Appearance => render_appearance_page(
            config,
            copy,
            glass,
            scale,
            prefer_semibold,
            std::rc::Rc::clone(&on_mutate_config),
        ),
        SettingsTab::VaultPrivacy => render_vault_privacy_page(
            config,
            copy,
            glass,
            scale,
            prefer_semibold,
            std::rc::Rc::clone(&on_mutate_config),
        ),
        SettingsTab::StorageBackup => render_storage_page(StoragePageParams {
            config,
            status_banner,
            copy,
            glass,
            scale,
            prefer_semibold,
            on_request_quick_clear,
        }),
        SettingsTab::OcrPlugins => {
            render_ocr_page(ocr_capability, copy, glass, scale, prefer_semibold)
        }
        SettingsTab::AboutUpdates => render_about_page(copy, glass, scale, prefer_semibold),
    };

    let right_panel = div()
        .flex_1()
        .h_full()
        .min_w_0()
        .rounded(scale.radius(14.0))
        .bg(glass.island_right_bg)
        .border(px(0.75))
        .border_color(glass.island_right_border)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .w_full()
                .px(scale.px(16.0))
                .py(scale.px(12.0))
                .border_b(px(1.0))
                .border_color(glass.divider)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(scale.font(14.5))
                        .line_height(scale.px(20.0))
                        .font_weight(ui_weight_bold(prefer_semibold))
                        .text_color(glass.text_strong)
                        .child(copy.settings_tab(active_tab)),
                )
                .child(close_circle_button(
                    "settings-close-btn",
                    glass,
                    scale,
                    on_close,
                )),
        )
        .child(
            div()
                .id("settings-right-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .p(scale.px(16.0))
                .flex()
                .flex_col()
                .gap(scale.px(14.0))
                .child(detail_body),
        );

    div()
        .w_full()
        .h_full()
        .flex()
        .gap(scale.px(10.0))
        .child(sidebar)
        .child(right_panel)
        .into_any_element()
}

fn render_general_page(
    config: &AppConfig,
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    mutate: std::rc::Rc<ConfigMutator>,
) -> AnyElement {
    let m1 = std::rc::Rc::clone(&mutate);
    let m2 = std::rc::Rc::clone(&mutate);
    let m3 = std::rc::Rc::clone(&mutate);
    let auto_paste = config.paste_mode == PasteActionMode::AutoPaste;
    let launch_login = config.launch_at_startup;
    let hide_fav = config.hide_favorites_in_all;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .child(section_header(
            copy.pick("全局快捷键", "Global Shortcuts"),
            None,
            glass,
            scale,
            prefer_semibold,
        ))
        .child(divided_card(
            vec![
                setting_row(
                    copy.pick("唤出 / 隐藏主面板", "Toggle Main Panel"),
                    None,
                    keycap_badge(config.toggle_hotkey.clone(), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("切换紧凑模式", "Toggle Compact Mode"),
                    None,
                    keycap_badge(config.compact_hotkey.clone(), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("暂停 / 恢复剪贴板监听", "Pause / Resume Monitoring"),
                    None,
                    keycap_badge(config.pause_hotkey.clone(), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
            ],
            glass,
            scale,
        ))
        .child(section_header(
            copy.pick("行为偏好", "Behavior"),
            None,
            glass,
            scale,
            prefer_semibold,
        ))
        .child(divided_card(
            vec![
                setting_row(
                    copy.pick("选中条目后自动直贴到目标应用", "Auto-paste on select"),
                    Some(SharedString::from(copy.pick(
                        "按 Enter 或双击后自动切回上一窗口并粘贴",
                        "Restores the previous window and pastes immediately",
                    ))),
                    toggle_switch(
                        "toggle-auto-paste",
                        ToggleMotion::settled(auto_paste),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m1(
                                Box::new(|c| {
                                    c.paste_mode = if c.paste_mode == PasteActionMode::AutoPaste {
                                        PasteActionMode::CopyOnly
                                    } else {
                                        PasteActionMode::AutoPaste
                                    };
                                }),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("开机自动启动", "Launch at login"),
                    None,
                    toggle_switch(
                        "toggle-launch-login",
                        ToggleMotion::settled(launch_login),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m2(
                                Box::new(|c| c.launch_at_startup = !c.launch_at_startup),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("“全部”列表中隐藏已收藏条目", "Hide favorites from All tab"),
                    None,
                    toggle_switch(
                        "toggle-hide-fav",
                        ToggleMotion::settled(hide_fav),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m3(
                                Box::new(|c| c.hide_favorites_in_all = !c.hide_favorites_in_all),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
            ],
            glass,
            scale,
        ))
        .into_any_element()
}

fn render_appearance_page(
    config: &AppConfig,
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    mutate: std::rc::Rc<ConfigMutator>,
) -> AnyElement {
    let m_sys = std::rc::Rc::clone(&mutate);
    let m_dark = std::rc::Rc::clone(&mutate);
    let m_light = std::rc::Rc::clone(&mutate);
    let mode_bar = segmented_control(
        "theme-mode-seg",
        vec![
            (
                SharedString::from(copy.theme_mode(ThemeMode::System)),
                config.theme_mode == ThemeMode::System,
                Box::new(move |_, win, cx| {
                    m_sys(Box::new(|c| c.theme_mode = ThemeMode::System), win, cx);
                }),
            ),
            (
                SharedString::from(copy.theme_mode(ThemeMode::AlwaysDark)),
                config.theme_mode == ThemeMode::AlwaysDark,
                Box::new(move |_, win, cx| {
                    m_dark(Box::new(|c| c.theme_mode = ThemeMode::AlwaysDark), win, cx);
                }),
            ),
            (
                SharedString::from(copy.theme_mode(ThemeMode::AlwaysLight)),
                config.theme_mode == ThemeMode::AlwaysLight,
                Box::new(move |_, win, cx| {
                    m_light(Box::new(|c| c.theme_mode = ThemeMode::AlwaysLight), win, cx);
                }),
            ),
        ],
        glass,
        scale,
        prefer_semibold,
    );

    let scale_presets: [u16; 4] = [100, 115, 125, 140];
    let mut scale_btns = div().flex().items_center().gap(scale.px(6.0));
    for pct in scale_presets {
        let m_pct = std::rc::Rc::clone(&mutate);
        scale_btns = scale_btns.child(secondary_pill_button(
            ("ui-scale-pct", usize::from(pct)),
            format!("{pct}%"),
            None,
            config.ui_scale_percent == pct,
            glass,
            scale,
            Box::new(move |_, win, cx| {
                m_pct(Box::new(move |c| c.ui_scale_percent = pct), win, cx);
            }),
        ));
    }

    let m_dec = std::rc::Rc::clone(&mutate);
    let m_inc = std::rc::Rc::clone(&mutate);
    let scale_stepper = div()
        .flex()
        .items_center()
        .gap(scale.px(6.0))
        .child(secondary_pill_button(
            "ui-scale-dec",
            "-",
            None,
            false,
            glass,
            scale,
            Box::new(move |_, win, cx| {
                m_dec(
                    Box::new(|c| {
                        c.ui_scale_percent = c.ui_scale_percent.saturating_sub(5).max(100)
                    }),
                    win,
                    cx,
                );
            }),
        ))
        .child(
            div()
                .min_w(scale.px(42.0))
                .text_center()
                .text_size(scale.font(12.0))
                .font_weight(ui_weight_bold(prefer_semibold))
                .text_color(glass.text_strong)
                .child(format!("{}%", config.ui_scale_percent)),
        )
        .child(secondary_pill_button(
            "ui-scale-inc",
            "+",
            None,
            false,
            glass,
            scale,
            Box::new(move |_, win, cx| {
                m_inc(
                    Box::new(|c| c.ui_scale_percent = (c.ui_scale_percent + 5).min(140)),
                    win,
                    cx,
                );
            }),
        ));

    let mut theme_row = div().w_full().flex().flex_wrap().gap(scale.px(8.0));
    for tid in ThemeId::ALL {
        let active = if tid.is_dark() {
            config.dark_theme == *tid
        } else {
            config.light_theme == *tid
        };
        let m_tid = std::rc::Rc::clone(&mutate);
        let chosen = *tid;
        theme_row = theme_row.child(secondary_pill_button(
            ("theme-preset", chosen as usize),
            chosen.display_name(),
            None,
            active,
            glass,
            scale,
            Box::new(move |_, win, cx| {
                m_tid(
                    Box::new(move |c| {
                        if chosen.is_dark() {
                            c.dark_theme = chosen;
                        } else {
                            c.light_theme = chosen;
                        }
                    }),
                    win,
                    cx,
                );
            }),
        ));
    }

    let m_vib = std::rc::Rc::clone(&mutate);
    let vib = config.window_vibrancy;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .child(mode_bar)
        .child(section_header(
            copy.pick("双主题预设", "Theme Presets"),
            None,
            glass,
            scale,
            prefer_semibold,
        ))
        .child(
            glass_card(12.0, 12.0, 10.0, glass, scale)
                .child(theme_row)
                .child(setting_row(
                    copy.pick("通透玻璃材质", "Translucent Glass Vibrancy"),
                    None,
                    toggle_switch(
                        "toggle-vibrancy",
                        ToggleMotion::settled(vib),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m_vib(
                                Box::new(|c| c.window_vibrancy = !c.window_vibrancy),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                )),
        )
        .child(section_header(
            copy.pick(
                "全局界面缩放（窗口、左侧与右侧字体留白等比联动）",
                "Global UI Scale (Sidebar & Detail Panes Synchronized)",
            ),
            Some(
                div()
                    .text_size(scale.font(11.0))
                    .font_weight(ui_weight_bold(prefer_semibold))
                    .text_color(glass.accent_text)
                    .child(format!(
                        "{:.0} × {:.0} px",
                        scale.dim(720.0),
                        scale.dim(500.0)
                    ))
                    .into_any_element(),
            ),
            glass,
            scale,
            prefer_semibold,
        ))
        .child(
            glass_card(12.0, 12.0, 8.0, glass, scale).child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(scale.px(10.0))
                    .child(scale_btns)
                    .child(scale_stepper),
            ),
        )
        .child(status_capsule(
            copy.pick(
                "WCAG 自动对比度保护 · 左右分栏与全量卡片统一响应全局缩放比例",
                "WCAG contrast protection active · Sidebar and every detail card scale in lockstep",
            ),
            glass,
            scale,
        ))
        .into_any_element()
}

fn render_vault_privacy_page(
    config: &AppConfig,
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    mutate: std::rc::Rc<ConfigMutator>,
) -> AnyElement {
    let m_prot = std::rc::Rc::clone(&mutate);
    let m_mask = std::rc::Rc::clone(&mutate);
    let cap_prot = config.hide_from_screen_capture;
    let mask_sens = config.mask_sensitive_preview;

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .child(status_capsule(
            copy.pick(
                "双库 SQLCipher ChaCha20 透明加密 · 账号保险箱独立隔离存储",
                "Dual SQLCipher ChaCha20 databases · Account Vault isolated in vault.db",
            ),
            glass,
            scale,
        ))
        .child(divided_card(
            vec![
                setting_row(
                    copy.pick("禁止录屏与截屏捕获窗口", "Block screen capture of window"),
                    Some(SharedString::from(copy.pick(
                        "开启后系统录屏与远程共享将自动隐藏剪贴板与保险箱内容",
                        "Prevents screen recorders and sharing tools from capturing the window",
                    ))),
                    toggle_switch(
                        "toggle-cap-prot",
                        ToggleMotion::settled(cap_prot),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m_prot(
                                Box::new(|c| {
                                    c.hide_from_screen_capture = !c.hide_from_screen_capture
                                }),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick(
                        "列表中自动脱敏显示敏感凭据",
                        "Mask sensitive credentials in list",
                    ),
                    None,
                    toggle_switch(
                        "toggle-mask-sens",
                        ToggleMotion::settled(mask_sens),
                        glass,
                        scale,
                        Box::new(move |_, win, cx| {
                            m_mask(
                                Box::new(|c| c.mask_sensitive_preview = !c.mask_sensitive_preview),
                                win,
                                cx,
                            );
                        }),
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
            ],
            glass,
            scale,
        ))
        .into_any_element()
}

struct StoragePageParams<'a> {
    config: &'a AppConfig,
    status_banner: Option<&'a str>,
    copy: CopyBook,
    glass: &'a GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
    on_request_quick_clear: ClickCallback,
}

fn render_storage_page(p: StoragePageParams<'_>) -> AnyElement {
    let StoragePageParams {
        config,
        status_banner,
        copy,
        glass,
        scale,
        prefer_semibold,
        on_request_quick_clear,
    } = p;
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .when_some(status_banner, |el, msg| {
            el.child(status_capsule(msg.to_owned(), glass, scale))
        })
        .child(section_header(
            copy.pick("快速清理", "Quick Maintenance"),
            None,
            glass,
            scale,
            prefer_semibold,
        ))
        .child(divided_card(
            vec![
                setting_row(
                    copy.clear_history_action(),
                    Some(SharedString::from(copy.pick(
                        "一键清空全部未收藏的普通剪贴板历史；完整保留所有收藏项、历史中的敏感凭据/账号记录以及独立加密的账号保险箱",
                        "Deletes all unpinned clipboard history while preserving pinned favorites, credential/account items, and the entire Account Vault",
                    ))),
                    danger_action_button(
                        "settings-quick-clear-btn",
                        copy.pick("一键清除", "Clear History"),
                        Some(AppIcon::Trash),
                        glass,
                        scale,
                        prefer_semibold,
                        on_request_quick_clear,
                    ),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("历史条目上限", "Maximum History Items"),
                    Some(SharedString::from(copy.pick(
                        "超出上限时按 LRU 自动淘汰非收藏历史",
                        "Oldest unpinned items are evicted automatically above this limit",
                    ))),
                    keycap_badge(format!("{}", config.retention.max_items), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
            ],
            glass,
            scale,
        ))
        .into_any_element()
}

fn render_ocr_page(
    cap: &OcrCapabilitySnapshot,
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
) -> AnyElement {
    let provider_label = if cap.active_display_name.is_empty() {
        copy.pick("系统原生 OCR", "OS Native OCR")
    } else {
        cap.active_display_name.as_ref()
    };
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .child(divided_card(
            vec![
                setting_row(
                    copy.pick("当前 OCR 引擎", "Active OCR Provider"),
                    Some(SharedString::from(copy.pick(
                        "后台异步探测，绝不阻塞主界面渲染",
                        "Probed asynchronously in background without blocking UI rendering",
                    ))),
                    keycap_badge(provider_label.to_owned(), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
                setting_row(
                    copy.pick("已安装离线插件", "Installed Offline Plugins"),
                    None,
                    keycap_badge(format!("{}", cap.installed_plugin_ids.len()), glass, scale),
                    glass,
                    scale,
                    prefer_semibold,
                ),
            ],
            glass,
            scale,
        ))
        .into_any_element()
}

fn render_about_page(
    copy: CopyBook,
    glass: &GlassTokens,
    scale: UiScale,
    prefer_semibold: bool,
) -> AnyElement {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(scale.px(12.0))
        .child(
            glass_card(16.0, 16.0, 10.0, glass, scale)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(scale.px(12.0))
                        .child(render_brand_mark(scale.px(42.0), scale.radius(10.0)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(scale.px(2.0))
                                .child(
                                    div()
                                        .text_size(scale.font(16.0))
                                        .font_weight(ui_weight_bold(prefer_semibold))
                                        .text_color(glass.text_strong)
                                        .child("ClipboardX"),
                                )
                                .child(
                                    div()
                                        .text_size(scale.font(11.5))
                                        .text_color(glass.text_muted)
                                        .child(format!("v{} · MIT Open Source", env!("CARGO_PKG_VERSION"))),
                                ),
                        ),
                )
                .child(
                    div()
                        .text_size(scale.font(12.0))
                        .line_height(scale.px(18.0))
                        .text_color(glass.text_secondary)
                        .child(copy.pick(
                            "纯离线、全量透明加密、零后台遥测的跨平台桌面剪贴板与账号保险箱。",
                            "Purely offline, encrypted, zero-telemetry cross-platform clipboard manager & account vault.",
                        )),
                ),
        )
        .into_any_element()
}
