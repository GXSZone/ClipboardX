#![forbid(unsafe_code)]

use clipboardx_model::PlatformError;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const BRAND_TRAY_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/tray_icon_64.png");
const TRAY_ICON_ID: &str = "clipboardx";
const TRAY_APP_TITLE: &str = "ClipboardX";

/// Actions triggered from the system tray icon, native Linux tray menu, or custom GPUI tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    ShowOrHide,
    OpenMenu { x: i32, y: i32 },
    TogglePause,
    IgnoreNextCopy,
    OpenSettings,
    Quit,
}

/// Localized label snapshot for OS-native tray menus (Linux KSNI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeTrayLabels {
    pub show_hide: String,
    pub pause_toggle: String,
    pub ignore_next_copy: String,
    pub settings: String,
    pub quit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeTrayMenuIds {
    show_id: MenuId,
    pause_id: MenuId,
    ignore_next_id: MenuId,
    settings_id: MenuId,
    quit_id: MenuId,
}

impl NativeTrayMenuIds {
    fn map_menu_id(&self, id: &MenuId) -> Option<TrayAction> {
        if id == &self.show_id {
            Some(TrayAction::ShowOrHide)
        } else if id == &self.pause_id {
            Some(TrayAction::TogglePause)
        } else if id == &self.ignore_next_id {
            Some(TrayAction::IgnoreNextCopy)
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
    show_item: MenuItem,
    pause_item: MenuItem,
    ignore_next_item: MenuItem,
    settings_item: MenuItem,
    quit_item: MenuItem,
}

impl NativeTrayMenu {
    fn sync_labels(&self, labels: &NativeTrayLabels) {
        if self.show_item.text() != labels.show_hide {
            self.show_item.set_text(&labels.show_hide);
        }
        if self.pause_item.text() != labels.pause_toggle {
            self.pause_item.set_text(&labels.pause_toggle);
        }
        if self.ignore_next_item.text() != labels.ignore_next_copy {
            self.ignore_next_item.set_text(&labels.ignore_next_copy);
        }
        if self.settings_item.text() != labels.settings {
            self.settings_item.set_text(&labels.settings);
        }
        if self.quit_item.text() != labels.quit {
            self.quit_item.set_text(&labels.quit);
        }
    }
}

fn build_native_tray_menu(
    labels: &NativeTrayLabels,
) -> Result<(Menu, NativeTrayMenu), PlatformError> {
    let menu = Menu::new();
    let show_item = MenuItem::new(&labels.show_hide, true, None);
    let pause_item = MenuItem::new(&labels.pause_toggle, true, None);
    let ignore_next_item = MenuItem::new(&labels.ignore_next_copy, true, None);
    let settings_item = MenuItem::new(&labels.settings, true, None);
    let separator = PredefinedMenuItem::separator();
    let quit_item = MenuItem::new(&labels.quit, true, None);

    menu.append_items(&[
        &show_item,
        &pause_item,
        &ignore_next_item,
        &settings_item,
        &separator,
        &quit_item,
    ])
    .map_err(|err| PlatformError::Tray(format!("append native tray menu items failed: {err}")))?;

    let ids = NativeTrayMenuIds {
        show_id: show_item.id().clone(),
        pause_id: pause_item.id().clone(),
        ignore_next_id: ignore_next_item.id().clone(),
        settings_id: settings_item.id().clone(),
        quit_id: quit_item.id().clone(),
    };

    Ok((
        menu,
        NativeTrayMenu {
            ids,
            show_item,
            pause_item,
            ignore_next_item,
            settings_item,
            quit_item,
        },
    ))
}

/// Manages the persistent minimalist desktop tray icon.
///
/// - On Windows and macOS (`uses_native_tray_menu == false`), routes left-click to direct panel
///   toggle and right-click to our custom borderless GPUI tray context menu.
/// - On Linux (`uses_native_tray_menu == true`), exports a pure-Rust D-Bus StatusNotifierItem
///   via KSNI (zero GTK runtime dependency), dispatching left-click activation through
///   [`TrayIconEvent`] and context-menu commands through [`MenuEvent`].
pub struct TrayService {
    _tray: TrayIcon,
    native_menu: Option<NativeTrayMenu>,
}

impl TrayService {
    pub fn create(labels: &NativeTrayLabels) -> Result<Self, PlatformError> {
        let icon = build_brand_tray_icon()?;
        let mut builder = TrayIconBuilder::new()
            .with_id(TRAY_ICON_ID)
            .with_tooltip(TRAY_APP_TITLE)
            .with_icon(icon);

        let native_menu = if crate::detect_capabilities().uses_native_tray_menu {
            let (menu, handle) = build_native_tray_menu(labels)?;
            builder = builder.with_title(TRAY_APP_TITLE).with_menu(Box::new(menu));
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

    /// Synchronizes all localized native tray menu item labels in place when changed.
    pub fn sync_labels(&self, labels: &NativeTrayLabels) {
        if let Some(native) = &self.native_menu {
            native.sync_labels(labels);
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

/// Decodes the embedded 64x64 ClipboardX brand tray icon derived from `assets/brand/app_icon.svg`.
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

    #[cfg(not(target_os = "macos"))]
    fn sample_labels() -> NativeTrayLabels {
        NativeTrayLabels {
            show_hide: "Show / Hide".to_owned(),
            pause_toggle: "Pause Monitoring".to_owned(),
            ignore_next_copy: "Ignore Next Copy".to_owned(),
            settings: "Settings".to_owned(),
            quit: "Quit".to_owned(),
        }
    }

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
    fn native_tray_menu_ids_map_all_five_actions() {
        let ids = NativeTrayMenuIds {
            show_id: MenuId::new("show"),
            pause_id: MenuId::new("pause"),
            ignore_next_id: MenuId::new("ignore-next"),
            settings_id: MenuId::new("settings"),
            quit_id: MenuId::new("quit"),
        };
        assert_eq!(ids.map_menu_id(&ids.show_id), Some(TrayAction::ShowOrHide));
        assert_eq!(
            ids.map_menu_id(&ids.pause_id),
            Some(TrayAction::TogglePause)
        );
        assert_eq!(
            ids.map_menu_id(&ids.ignore_next_id),
            Some(TrayAction::IgnoreNextCopy)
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
    fn native_tray_menu_maps_all_five_actions_and_syncs_localized_labels() {
        let initial = sample_labels();
        let built = build_native_tray_menu(&initial);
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
                native.ids.map_menu_id(&native.ids.ignore_next_id),
                Some(TrayAction::IgnoreNextCopy)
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

            assert_eq!(native.show_item.text(), "Show / Hide");
            assert_eq!(native.pause_item.text(), "Pause Monitoring");
            assert_eq!(native.ignore_next_item.text(), "Ignore Next Copy");
            assert_eq!(native.settings_item.text(), "Settings");
            assert_eq!(native.quit_item.text(), "Quit");

            let updated = NativeTrayLabels {
                show_hide: "显示 / 隐藏 ClipboardX".to_owned(),
                pause_toggle: "恢复剪贴板监听".to_owned(),
                ignore_next_copy: "将跳过下一次复制…".to_owned(),
                settings: "打开设置".to_owned(),
                quit: "退出 ClipboardX".to_owned(),
            };
            native.sync_labels(&updated);
            assert_eq!(native.show_item.text(), updated.show_hide);
            assert_eq!(native.pause_item.text(), updated.pause_toggle);
            assert_eq!(native.ignore_next_item.text(), updated.ignore_next_copy);
            assert_eq!(native.settings_item.text(), updated.settings);
            assert_eq!(native.quit_item.text(), updated.quit);
        }
    }
}
