#![forbid(unsafe_code)]

use clipboardx_model::PlatformError;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const BRAND_TRAY_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/tray_icon_64.png");

/// Actions triggered from the system tray icon, native Linux tray menu, or custom GPUI tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowOrHide,
    OpenMenu { x: i32, y: i32 },
    TogglePause,
    OpenSettings,
    Quit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeTrayMenuIds {
    show_id: MenuId,
    pause_id: MenuId,
    settings_id: MenuId,
    quit_id: MenuId,
}

impl NativeTrayMenuIds {
    fn map_menu_id(&self, id: &MenuId) -> Option<TrayAction> {
        if id == &self.show_id {
            Some(TrayAction::ShowOrHide)
        } else if id == &self.pause_id {
            Some(TrayAction::TogglePause)
        } else if id == &self.settings_id {
            Some(TrayAction::OpenSettings)
        } else if id == &self.quit_id {
            Some(TrayAction::Quit)
        } else {
            None
        }
    }
}

struct NativeTrayMenu {
    ids: NativeTrayMenuIds,
    pause_item: MenuItem,
}

fn build_native_tray_menu(
    show_label: &str,
    pause_label: &str,
    settings_label: &str,
    quit_label: &str,
) -> Result<(Menu, NativeTrayMenu), PlatformError> {
    let menu = Menu::new();
    let show_item = MenuItem::new(show_label, true, None);
    let pause_item = MenuItem::new(pause_label, true, None);
    let settings_item = MenuItem::new(settings_label, true, None);
    let separator = PredefinedMenuItem::separator();
    let quit_item = MenuItem::new(quit_label, true, None);

    menu.append_items(&[
        &show_item,
        &pause_item,
        &settings_item,
        &separator,
        &quit_item,
    ])
    .map_err(|err| PlatformError::Tray(format!("append native tray menu items failed: {err}")))?;

    let ids = NativeTrayMenuIds {
        show_id: show_item.id().clone(),
        pause_id: pause_item.id().clone(),
        settings_id: settings_item.id().clone(),
        quit_id: quit_item.id().clone(),
    };

    Ok((menu, NativeTrayMenu { ids, pause_item }))
}

/// Manages the persistent minimalist desktop tray icon.
///
/// - On Windows and macOS (`uses_native_tray_menu == false`), routes left-click to direct panel
///   toggle and right-click to our custom borderless GPUI tray context menu.
/// - On Linux (`uses_native_tray_menu == true`, tray-icon #104), attaches a native
///   `tray_icon::menu::Menu` so AppIndicator / KSNI trays respond reliably to clicks and dispatch
///   actions through [`MenuEvent`].
pub struct TrayService {
    _tray: TrayIcon,
    native_menu: Option<NativeTrayMenu>,
}

impl TrayService {
    pub fn create(
        show_label: &str,
        pause_label: &str,
        settings_label: &str,
        quit_label: &str,
    ) -> Result<Self, PlatformError> {
        let icon = build_brand_tray_icon()?;
        let mut builder = TrayIconBuilder::new()
            .with_tooltip("ClipboardX")
            .with_icon(icon);

        let native_menu = if crate::detect_capabilities().uses_native_tray_menu {
            let (menu, handle) =
                build_native_tray_menu(show_label, pause_label, settings_label, quit_label)?;
            builder = builder.with_menu(Box::new(menu));
            Some(handle)
        } else {
            None
        };

        let tray = builder
            .build()
            .map_err(|err| PlatformError::Tray(format!("create tray icon failed: {err}")))?;

        Ok(Self {
            _tray: tray,
            native_menu,
        })
    }

    pub fn set_paused_label(&self, label: &str) {
        if let Some(native) = &self.native_menu {
            native.pause_item.set_text(label);
        }
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        if let Some(native) = &self.native_menu {
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if let Some(action) = native.ids.map_menu_id(ev.id()) {
                    return Some(action);
                }
            }
        }

        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button,
                button_state: MouseButtonState::Up,
                position,
                ..
            } = ev
            {
                match button {
                    MouseButton::Left => return Some(TrayAction::ShowOrHide),
                    MouseButton::Right => {
                        return Some(TrayAction::OpenMenu {
                            x: position.x.round() as i32,
                            y: position.y.round() as i32,
                        });
                    }
                    _ => {}
                }
            }
        }
        None
    }
}

/// Decodes the embedded 64x64 unified FrostLight ClipboardX tray icon derived from `assets/brand/app_icon.svg`.
fn build_brand_tray_icon() -> Result<Icon, PlatformError> {
    let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG)
        .map_err(|err| PlatformError::Tray(format!("decode brand tray icon failed: {err}")))?
        .to_rgba8();
    let (width, height) = decoded.dimensions();
    Icon::from_rgba(decoded.into_raw(), width, height)
        .map_err(|err| PlatformError::Tray(format!("build tray icon pixels failed: {err}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_brand_tray_icon_decodes_to_64x64_rgba() {
        let decoded = image::load_from_memory(BRAND_TRAY_ICON_PNG);
        assert!(decoded.is_ok());
        if let Ok(img) = decoded {
            let rgba = img.to_rgba8();
            assert_eq!(rgba.dimensions(), (64, 64));
        }
    }

    #[test]
    fn native_tray_menu_ids_map_all_four_actions() {
        let ids = NativeTrayMenuIds {
            show_id: MenuId::new("show"),
            pause_id: MenuId::new("pause"),
            settings_id: MenuId::new("settings"),
            quit_id: MenuId::new("quit"),
        };
        assert_eq!(ids.map_menu_id(&ids.show_id), Some(TrayAction::ShowOrHide));
        assert_eq!(
            ids.map_menu_id(&ids.pause_id),
            Some(TrayAction::TogglePause)
        );
        assert_eq!(
            ids.map_menu_id(&ids.settings_id),
            Some(TrayAction::OpenSettings)
        );
        assert_eq!(ids.map_menu_id(&ids.quit_id), Some(TrayAction::Quit));
        assert_eq!(ids.map_menu_id(&MenuId::new("unrelated-id")), None);
    }

    // `muda::Menu::new()` enforces AppKit main-thread creation on macOS (where native tray menus
    // are disabled anyway via `uses_native_tray_menu == false`), whereas `cargo test` runs on
    // worker threads.
    #[cfg(not(target_os = "macos"))]
    #[test]
    fn native_tray_menu_maps_all_four_actions_and_updates_pause_label() {
        let built = build_native_tray_menu("Show / Hide", "Pause Monitoring", "Settings", "Quit");
        assert!(built.is_ok());
        if let Ok((_menu, native)) = built {
            assert_eq!(
                native.ids.map_menu_id(&native.ids.show_id),
                Some(TrayAction::ShowOrHide)
            );
            assert_eq!(
                native.ids.map_menu_id(&native.ids.pause_id),
                Some(TrayAction::TogglePause)
            );
            assert_eq!(
                native.ids.map_menu_id(&native.ids.settings_id),
                Some(TrayAction::OpenSettings)
            );
            assert_eq!(
                native.ids.map_menu_id(&native.ids.quit_id),
                Some(TrayAction::Quit)
            );
            assert_eq!(native.ids.map_menu_id(&MenuId::new("unrelated-id")), None);

            assert_eq!(native.pause_item.text(), "Pause Monitoring");
            native.pause_item.set_text("Resume Monitoring");
            assert_eq!(native.pause_item.text(), "Resume Monitoring");
        }
    }
}
