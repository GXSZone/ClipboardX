//! macOS menu-bar `NSStatusItem` tray host built on `tray-icon`.

#[cfg(target_os = "macos")]
mod imp {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    use cbx_model::{PlatformError, TrayEvent};
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    pub fn start_tray(
        icon_rgba: Vec<u8>,
        icon_width: u32,
        icon_height: u32,
        tooltip: &str,
        callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        let icon = Icon::from_rgba(icon_rgba, icon_width, icon_height)
            .map_err(|e| PlatformError::Tray(format!("invalid tray icon RGBA: {e}")))?;
        let tray = TrayIconBuilder::new()
            .with_icon(icon)
            .with_tooltip(tooltip)
            .build()
            .map_err(|e| PlatformError::Tray(format!("create macOS status item failed: {e}")))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);
        let receiver = TrayIconEvent::receiver().clone();
        let _ = std::thread::Builder::new()
            .name("cbx-macos-tray-events".to_owned())
            .spawn(move || {
                while !stop_worker.load(Ordering::Relaxed) {
                    let Ok(ev) = receiver.recv() else {
                        break;
                    };
                    if stop_worker.load(Ordering::Relaxed) {
                        break;
                    }
                    match ev {
                        TrayIconEvent::Click {
                            button: MouseButton::Left,
                            button_state: MouseButtonState::Up,
                            ..
                        } => callback(TrayEvent::PrimaryClick),
                        TrayIconEvent::Click {
                            button: MouseButton::Right,
                            button_state: MouseButtonState::Up,
                            position,
                            ..
                        } => callback(TrayEvent::OpenCustomMenu {
                            x: position.x.round() as i32,
                            y: position.y.round() as i32,
                        }),
                        _ => {}
                    }
                }
            });

        Ok(TrayHostHandle::new(move || {
            stop.store(true, Ordering::Relaxed);
            drop(tray);
        }))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use cbx_model::PlatformError;
    use cbx_plat_desktop::{TrayEventCallback, TrayHostHandle};

    pub fn start_tray(
        _icon_rgba: Vec<u8>,
        _icon_width: u32,
        _icon_height: u32,
        _tooltip: &str,
        _callback: TrayEventCallback,
    ) -> Result<TrayHostHandle, PlatformError> {
        Ok(TrayHostHandle::noop())
    }
}

pub(crate) use imp::start_tray;
