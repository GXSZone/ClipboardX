//! Linux AppIndicator / KSNI native system tray host with full semantic menu actions.

use cbx_model::{PlatformError, TrayMenuAction};
use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle, TrayMenuLabels};

/// Pure menu-identifier lookup table shared across live Linux menus and cross-platform tests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayActionIdMap {
    pub toggle_id: String,
    pub pause_id: String,
    pub clear_history_id: String,
    pub settings_id: String,
    pub quit_id: String,
}

impl TrayActionIdMap {
    /// Resolves a menu item identifier into its semantic [`TrayMenuAction`].
    pub fn resolve(&self, raw_id: &str) -> Option<TrayMenuAction> {
        if raw_id == self.toggle_id {
            Some(TrayMenuAction::TogglePanel)
        } else if raw_id == self.pause_id {
            Some(TrayMenuAction::TogglePauseMonitoring)
        } else if raw_id == self.clear_history_id {
            Some(TrayMenuAction::ClearHistoryKeepFavoritesAndAccounts)
        } else if raw_id == self.settings_id {
            Some(TrayMenuAction::OpenSettings)
        } else if raw_id == self.quit_id {
            Some(TrayMenuAction::Quit)
        } else {
            None
        }
    }
}

/// Computes the pause/resume menu item label for the current monitoring pause state.
pub fn pause_label_for_state(is_paused: bool, labels: &TrayMenuLabels) -> &str {
    if is_paused {
        &labels.resume_monitoring
    } else {
        &labels.pause_monitoring
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use std::cell::RefCell;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use cbx_model::{PlatformError, TrayEvent};
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle, TrayMenuLabels};
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    use super::{TrayActionIdMap, pause_label_for_state};

    struct ActiveTrayMenuItems {
        toggle_item: MenuItem,
        pause_item: MenuItem,
        clear_history_item: MenuItem,
        settings_item: MenuItem,
        quit_item: MenuItem,
    }

    thread_local! {
        static ACTIVE_MENU_ITEMS: RefCell<Option<ActiveTrayMenuItems>> = const { RefCell::new(None) };
    }

    pub fn start_tray(
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        labels: &TrayMenuLabels,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        let icon = Icon::from_rgba(icon_rgba, icon_width, icon_height)
            .map_err(|err| PlatformError::Tray(format!("invalid tray icon RGBA: {err}")))?;

        let menu = Menu::new();
        let toggle_item = MenuItem::new(&labels.toggle_panel, true, None);
        let pause_item = MenuItem::new(&labels.pause_monitoring, true, None);
        let clear_history_item =
            MenuItem::new(&labels.clear_history_keep_fav_and_accounts, true, None);
        let settings_item = MenuItem::new(&labels.open_settings, true, None);
        let separator = PredefinedMenuItem::separator();
        let quit_item = MenuItem::new(&labels.quit, true, None);

        menu.append_items(&[
            &toggle_item,
            &pause_item,
            &clear_history_item,
            &settings_item,
            &separator,
            &quit_item,
        ])
        .map_err(|err| PlatformError::Tray(format!("append tray menu items failed: {err}")))?;

        let id_map = TrayActionIdMap {
            toggle_id: toggle_item.id().as_ref().to_owned(),
            pause_id: pause_item.id().as_ref().to_owned(),
            clear_history_id: clear_history_item.id().as_ref().to_owned(),
            settings_id: settings_item.id().as_ref().to_owned(),
            quit_id: quit_item.id().as_ref().to_owned(),
        };

        let tray = TrayIconBuilder::new()
            .with_tooltip(tooltip)
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .build()
            .map_err(|err| PlatformError::Tray(format!("create Linux tray icon failed: {err}")))?;

        ACTIVE_MENU_ITEMS.with(|slot| {
            *slot.borrow_mut() = Some(ActiveTrayMenuItems {
                toggle_item,
                pause_item,
                clear_history_item,
                settings_item,
                quit_item,
            });
        });

        let callback = Arc::new(callback);
        let stop = Arc::new(AtomicBool::new(false));

        let stop_menu = Arc::clone(&stop);
        let cb_menu = Arc::clone(&callback);
        let menu_rx = MenuEvent::receiver().clone();
        let _ = std::thread::Builder::new()
            .name("cbx-linux-tray-menu".to_owned())
            .spawn(move || {
                while !stop_menu.load(Ordering::Acquire) {
                    let Ok(ev) = menu_rx.recv() else {
                        break;
                    };
                    if stop_menu.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(action) = id_map.resolve(ev.id().as_ref()) {
                        cb_menu(TrayEvent::Action(action));
                    }
                }
            });

        let stop_icon = Arc::clone(&stop);
        let cb_icon = Arc::clone(&callback);
        let icon_rx = TrayIconEvent::receiver().clone();
        let _ = std::thread::Builder::new()
            .name("cbx-linux-tray-icon".to_owned())
            .spawn(move || {
                while !stop_icon.load(Ordering::Acquire) {
                    let Ok(ev) = icon_rx.recv() else {
                        break;
                    };
                    if stop_icon.load(Ordering::Acquire) {
                        break;
                    }
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = ev
                    {
                        cb_icon(TrayEvent::PrimaryClick);
                    }
                }
            });

        Ok(TrayHostHandle::new(move || {
            stop.store(true, Ordering::Release);
            ACTIVE_MENU_ITEMS.with(|slot| {
                *slot.borrow_mut() = None;
            });
            drop(tray);
        }))
    }

    pub fn update_tray_menu_state(is_paused: bool, labels: &TrayMenuLabels) {
        ACTIVE_MENU_ITEMS.with(|slot| {
            if let Some(items) = slot.borrow().as_ref() {
                items.toggle_item.set_text(&labels.toggle_panel);
                items
                    .pause_item
                    .set_text(pause_label_for_state(is_paused, labels));
                items
                    .clear_history_item
                    .set_text(&labels.clear_history_keep_fav_and_accounts);
                items.settings_item.set_text(&labels.open_settings);
                items.quit_item.set_text(&labels.quit);
            }
        });
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    use cbx_model::PlatformError;
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle, TrayMenuLabels};

    pub fn start_tray(
        _icon_rgba: Vec<u8>,
        _icon_width: u32,
        _icon_height: u32,
        _tooltip: &str,
        _labels: &TrayMenuLabels,
        _callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        Ok(TrayHostHandle::noop())
    }

    pub fn update_tray_menu_state(_is_paused: bool, _labels: &TrayMenuLabels) {}
}

pub fn start_tray(
    icon_rgba: Vec<u8>,
    icon_width: u32,
    icon_height: u32,
    tooltip: &str,
    labels: &TrayMenuLabels,
    callback: TrayEventCallback,
) -> Result<TrayHostHandle, PlatformError> {
    imp::start_tray(
        icon_rgba,
        icon_width,
        icon_height,
        tooltip,
        labels,
        callback,
    )
}

pub fn update_tray_menu_state(is_paused: bool, labels: &TrayMenuLabels) {
    imp::update_tray_menu_state(is_paused, labels);
}
