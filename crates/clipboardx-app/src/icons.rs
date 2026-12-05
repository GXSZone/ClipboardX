use std::borrow::Cow;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use clipboardx_model::{
    BlindDragMoveDecision, BlindDragOrigin, HotkeyKeyDecision, WindowInputArbiter,
};
use clipboardx_platform::{
    begin_native_window_drag, cursor_screen_pos, move_own_window_visual_to,
    own_window_visual_origin,
};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, App, AssetSource, ElementId, Entity, Hsla, Image, ImageFormat, ImageSource,
    IntoElement, KeyDownEvent, MouseButton, MouseMoveEvent, ObjectFit, Pixels, Point, Result,
    SharedString, Styled, Window, div, img, px, relative, svg,
};

static WINDOW_INPUT_ARBITER: OnceLock<Mutex<WindowInputArbiter>> = OnceLock::new();

fn with_input_arbiter<R>(f: impl FnOnce(&mut WindowInputArbiter) -> R) -> R {
    let lock = WINDOW_INPUT_ARBITER.get_or_init(|| Mutex::new(WindowInputArbiter::new()));
    let mut guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
    f(&mut guard)
}

/// Built-in vector icons embedded into the application binary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppIcon {
    Search,
    CollapseSidebar,
    ExpandSidebar,
    Pause,
    Settings,
    Close,
    ArrowLeft,
    ChevronLeft,
    ChevronRight,
    ChevronDown,
    Check,
    Shield,
    Priv,
    Lock,
    Plus,
    Key,
    Bolt,
    Eye,
    Download,
    Upload,
    CheckUpdate,
    NewVer,
    External,
    Code,
    Link,
    Text,
    File,
    Image,
    Folder,
    Copy,
    Paste,
    Clipboard,
    Pin,
    PinScreen,
    Star,
    Edit,
    Trash,
    Sparkles,
    Sliders,
    Palette,
    Database,
    ScanText,
    Info,
}

impl AppIcon {
    /// Returns the dedicated sidebar icon for each [`clipboardx_model::SettingsTab`].
    pub const fn for_settings_tab(tab: clipboardx_model::SettingsTab) -> Self {
        match tab {
            clipboardx_model::SettingsTab::General => Self::Sliders,
            clipboardx_model::SettingsTab::Appearance => Self::Palette,
            clipboardx_model::SettingsTab::VaultPrivacy => Self::Lock,
            clipboardx_model::SettingsTab::StorageBackup => Self::Database,
            clipboardx_model::SettingsTab::OcrPlugins => Self::ScanText,
            clipboardx_model::SettingsTab::AboutUpdates => Self::Info,
        }
    }

    pub const fn asset_path(self) -> &'static str {
        match self {
            Self::Search => "icons/search.svg",
            Self::CollapseSidebar => "icons/collapse_sidebar.svg",
            Self::ExpandSidebar => "icons/expand_sidebar.svg",
            Self::Pause => "icons/pause.svg",
            Self::Settings => "icons/settings.svg",
            Self::Close => "icons/close.svg",
            Self::ArrowLeft => "icons/arrow_left.svg",
            Self::ChevronLeft => "icons/chevron_left.svg",
            Self::ChevronRight => "icons/chevron_right.svg",
            Self::ChevronDown => "icons/chevron_down.svg",
            Self::Check => "icons/check.svg",
            Self::Shield => "icons/shield.svg",
            Self::Priv => "icons/priv.svg",
            Self::Lock => "icons/lock.svg",
            Self::Plus => "icons/plus.svg",
            Self::Key => "icons/key.svg",
            Self::Bolt => "icons/bolt.svg",
            Self::Eye => "icons/eye.svg",
            Self::Download => "icons/download.svg",
            Self::Upload => "icons/upload.svg",
            Self::CheckUpdate => "icons/check_update.svg",
            Self::NewVer => "icons/new_ver.svg",
            Self::External => "icons/external.svg",
            Self::Code => "icons/code.svg",
            Self::Link => "icons/link.svg",
            Self::Text => "icons/text.svg",
            Self::File => "icons/file.svg",
            Self::Image => "icons/image.svg",
            Self::Folder => "icons/folder.svg",
            Self::Copy => "icons/copy.svg",
            Self::Paste => "icons/paste.svg",
            Self::Clipboard => "icons/clipboard.svg",
            Self::Pin => "icons/pin.svg",
            Self::PinScreen => "icons/pin_screen.svg",
            Self::Star => "icons/star.svg",
            Self::Edit => "icons/edit.svg",
            Self::Trash => "icons/trash.svg",
            Self::Sparkles => "icons/sparkles.svg",
            Self::Sliders => "icons/sliders.svg",
            Self::Palette => "icons/palette.svg",
            Self::Database => "icons/database.svg",
            Self::ScanText => "icons/scan_text.svg",
            Self::Info => "icons/info.svg",
        }
    }
}

const APP_SVG_ASSETS: &[(&str, &[u8])] = &[
    (
        AppIcon::Search.asset_path(),
        include_bytes!("../../../assets/icons/search.svg"),
    ),
    (
        AppIcon::CollapseSidebar.asset_path(),
        include_bytes!("../../../assets/icons/collapse_sidebar.svg"),
    ),
    (
        AppIcon::ExpandSidebar.asset_path(),
        include_bytes!("../../../assets/icons/expand_sidebar.svg"),
    ),
    (
        AppIcon::Pause.asset_path(),
        include_bytes!("../../../assets/icons/pause.svg"),
    ),
    (
        AppIcon::Settings.asset_path(),
        include_bytes!("../../../assets/icons/settings.svg"),
    ),
    (
        AppIcon::Close.asset_path(),
        include_bytes!("../../../assets/icons/close.svg"),
    ),
    (
        AppIcon::ArrowLeft.asset_path(),
        include_bytes!("../../../assets/icons/arrow_left.svg"),
    ),
    (
        AppIcon::ChevronLeft.asset_path(),
        include_bytes!("../../../assets/icons/chevron_left.svg"),
    ),
    (
        AppIcon::ChevronRight.asset_path(),
        include_bytes!("../../../assets/icons/chevron_right.svg"),
    ),
    (
        AppIcon::ChevronDown.asset_path(),
        include_bytes!("../../../assets/icons/chevron_down.svg"),
    ),
    (
        AppIcon::Check.asset_path(),
        include_bytes!("../../../assets/icons/check.svg"),
    ),
    (
        AppIcon::Shield.asset_path(),
        include_bytes!("../../../assets/icons/shield.svg"),
    ),
    (
        AppIcon::Priv.asset_path(),
        include_bytes!("../../../assets/icons/priv.svg"),
    ),
    (
        AppIcon::Lock.asset_path(),
        include_bytes!("../../../assets/icons/lock.svg"),
    ),
    (
        AppIcon::Plus.asset_path(),
        include_bytes!("../../../assets/icons/plus.svg"),
    ),
    (
        AppIcon::Key.asset_path(),
        include_bytes!("../../../assets/icons/key.svg"),
    ),
    (
        AppIcon::Bolt.asset_path(),
        include_bytes!("../../../assets/icons/bolt.svg"),
    ),
    (
        AppIcon::Eye.asset_path(),
        include_bytes!("../../../assets/icons/eye.svg"),
    ),
    (
        AppIcon::Download.asset_path(),
        include_bytes!("../../../assets/icons/download.svg"),
    ),
    (
        AppIcon::Upload.asset_path(),
        include_bytes!("../../../assets/icons/upload.svg"),
    ),
    (
        AppIcon::CheckUpdate.asset_path(),
        include_bytes!("../../../assets/icons/check_update.svg"),
    ),
    (
        AppIcon::NewVer.asset_path(),
        include_bytes!("../../../assets/icons/new_ver.svg"),
    ),
    (
        AppIcon::External.asset_path(),
        include_bytes!("../../../assets/icons/external.svg"),
    ),
    (
        AppIcon::Code.asset_path(),
        include_bytes!("../../../assets/icons/code.svg"),
    ),
    (
        AppIcon::Link.asset_path(),
        include_bytes!("../../../assets/icons/link.svg"),
    ),
    (
        AppIcon::Text.asset_path(),
        include_bytes!("../../../assets/icons/text.svg"),
    ),
    (
        AppIcon::File.asset_path(),
        include_bytes!("../../../assets/icons/file.svg"),
    ),
    (
        AppIcon::Image.asset_path(),
        include_bytes!("../../../assets/icons/image.svg"),
    ),
    (
        AppIcon::Folder.asset_path(),
        include_bytes!("../../../assets/icons/folder.svg"),
    ),
    (
        AppIcon::Copy.asset_path(),
        include_bytes!("../../../assets/icons/copy.svg"),
    ),
    (
        AppIcon::Paste.asset_path(),
        include_bytes!("../../../assets/icons/paste.svg"),
    ),
    (
        AppIcon::Clipboard.asset_path(),
        include_bytes!("../../../assets/icons/clipboard.svg"),
    ),
    (
        AppIcon::Pin.asset_path(),
        include_bytes!("../../../assets/icons/pin.svg"),
    ),
    (
        AppIcon::PinScreen.asset_path(),
        include_bytes!("../../../assets/icons/pin_screen.svg"),
    ),
    (
        AppIcon::Star.asset_path(),
        include_bytes!("../../../assets/icons/star.svg"),
    ),
    (
        AppIcon::Edit.asset_path(),
        include_bytes!("../../../assets/icons/edit.svg"),
    ),
    (
        AppIcon::Trash.asset_path(),
        include_bytes!("../../../assets/icons/trash.svg"),
    ),
    (
        AppIcon::Sparkles.asset_path(),
        include_bytes!("../../../assets/icons/sparkles.svg"),
    ),
    (
        AppIcon::Sliders.asset_path(),
        include_bytes!("../../../assets/icons/sliders.svg"),
    ),
    (
        AppIcon::Palette.asset_path(),
        include_bytes!("../../../assets/icons/palette.svg"),
    ),
    (
        AppIcon::Database.asset_path(),
        include_bytes!("../../../assets/icons/database.svg"),
    ),
    (
        AppIcon::ScanText.asset_path(),
        include_bytes!("../../../assets/icons/scan_text.svg"),
    ),
    (
        AppIcon::Info.asset_path(),
        include_bytes!("../../../assets/icons/info.svg"),
    ),
];

const BRAND_APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/brand/app_icon_256.png");

fn brand_app_icon_image() -> Arc<Image> {
    static ICON: OnceLock<Arc<Image>> = OnceLock::new();
    Arc::clone(ICON.get_or_init(|| {
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            BRAND_APP_ICON_PNG.to_vec(),
        ))
    }))
}

/// Unified asset source serving bundled application SVG icons first,
/// falling back to `gpui_kit::assets::AllAssets` for supplementary controls.
#[derive(Clone, Copy, Debug, Default)]
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some((_, bytes)) = APP_SVG_ASSETS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        gpui_kit::assets::AllAssets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut items = gpui_kit::assets::AllAssets.list(path)?;
        for (p, _) in APP_SVG_ASSETS {
            if p.starts_with(path) {
                items.push((*p).into());
            }
        }
        Ok(items)
    }
}

/// Renders a bundled vector SVG icon tinted with `color`.
pub fn app_icon(icon: AppIcon, size_px: f32, color: Hsla) -> AnyElement {
    svg()
        .path(icon.asset_path())
        .size(px(size_px))
        .flex_shrink_0()
        .text_color(color)
        .into_any_element()
}

/// Renders the unified FrostLight ClipboardX squircle application icon derived from `assets/brand/app_icon.svg`.
pub fn brand_app_icon(size_px: f32) -> AnyElement {
    img(ImageSource::Image(brand_app_icon_image()))
        .size(px(size_px))
        .object_fit(ObjectFit::Contain)
        .flex_shrink_0()
        .into_any_element()
}

/// Renders a supplementary built-in kit icon for auxiliary controls.
pub fn kit_icon(name: IconName, size_px: f32, color: Hsla) -> AnyElement {
    Icon::new(name)
        .with_size(px(size_px))
        .text_color(color)
        .into_any_element()
}

/// Extracts the currently selected non-empty text slice from a read-only `TextareaState`.
pub fn selected_textarea_snippet(state: &Entity<TextareaState>, cx: &App) -> Option<String> {
    let selected = state.read(cx).selected_text().to_string();
    if selected.is_empty() {
        None
    } else {
        Some(selected)
    }
}

/// Synchronizes a read-only `TextareaState` only when its content actually changed,
/// preserving any active user text selection across re-renders.
pub fn sync_readonly_textarea(
    state: &Entity<TextareaState>,
    value: &str,
    window: &mut Window,
    cx: &mut App,
) {
    let unchanged = state.read(cx).value().as_ref() == value;
    if !unchanged {
        let next = value.to_owned();
        state.update(cx, |st, cx| {
            st.set_value(next, window, cx);
        });
    }
}

/// Callback invoked when copying a highlighted text selection silently (suppressed from history).
pub type CopySelectedCallback = Rc<dyn Fn(String, &mut App)>;

/// Renders a borderless, transparent, read-only selectable multi-line text area shielded
/// from outer blind window dragging and native drag hitboxes so users can highlight and
/// copy partial snippets freely. Intercepts `Ctrl+C` / `Cmd+C` to route selected snippets
/// through `on_copy_selected` (silently suppressed from polluting clipboard history).
pub fn render_selectable_text_box(
    id: impl Into<ElementId>,
    state: &Entity<TextareaState>,
    font_px: f32,
    line_px: f32,
    font_family: impl Into<SharedString>,
    text_color: Hsla,
    on_copy_selected: CopySelectedCallback,
) -> AnyElement {
    let state_for_key = state.clone();
    let font_family: SharedString = font_family.into();
    div()
        .id(id)
        .occlude()
        .size_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
            cx.stop_propagation();
        })
        .on_key_down(move |ev: &KeyDownEvent, _, cx| {
            let ks = &ev.keystroke;
            let primary_mod = if crate::shell::policy::primary_modifier_is_command() {
                ks.modifiers.platform && !ks.modifiers.control
            } else {
                ks.modifiers.control && !ks.modifiers.alt
            };
            if primary_mod
                && !ks.modifiers.shift
                && ks.key.eq_ignore_ascii_case("c")
                && let Some(selected) = selected_textarea_snippet(&state_for_key, cx)
            {
                on_copy_selected(selected, cx);
                cx.stop_propagation();
            }
        })
        .child(
            Textarea::new(state)
                .appearance(false)
                .bordered(false)
                .readonly(true)
                .h(relative(1.0))
                .p_0()
                .font_family(font_family)
                .text_size(px(font_px))
                .line_height(px(line_px))
                .text_color(text_color),
        )
        .into_any_element()
}

/// Wraps an interactive text input container so mouse-drag text selection never triggers window dragging.
pub fn input_shield(id: impl Into<ElementId>, inner: AnyElement) -> AnyElement {
    div()
        .id(id)
        .w_full()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
            cx.stop_propagation();
        })
        .child(inner)
        .into_any_element()
}

/// Returns whether a blind window drag is currently in progress.
pub fn is_blind_dragging() -> bool {
    with_input_arbiter(|arbiter| arbiter.is_blind_dragging())
}

/// Returns `true` if the latest pointer press-move-release cycle was consumed by a blind
/// window drag (`>= 4px` movement), preventing accidental item activation or button clicks.
pub fn was_blind_drag_consumed() -> bool {
    with_input_arbiter(|arbiter| arbiter.was_blind_drag_consumed())
}

/// Resets blind-drag consumption flags on a fresh left-button press inside an interactive row or pill.
pub fn reset_blind_drag_click_guard() {
    with_input_arbiter(WindowInputArbiter::on_interactive_mouse_down);
}

/// Arms hotkey hold protection on the shared [`WindowInputArbiter`], blocking search-input focus
/// and repeat keystroke leakage until the physical trigger key lifts.
pub fn arm_hotkey_hold(hotkey_spec: &str) -> bool {
    with_input_arbiter(|arbiter| arbiter.arm_hotkey_hold(hotkey_spec))
}

/// Returns whether the global toggle hotkey main trigger key is still guarded as held.
pub fn is_hotkey_held() -> bool {
    with_input_arbiter(|arbiter| arbiter.is_hotkey_held())
}

/// Arbitrates a panel key-down event against active hotkey hold protection.
pub fn handle_hotkey_key_down(key: &str) -> HotkeyKeyDecision {
    with_input_arbiter(|arbiter| arbiter.on_key_down(key))
}

/// Polls physical trigger-key release; returns `true` once when focus should hand off to search.
pub fn poll_hotkey_physical_release(main_key_physically_held: bool) -> bool {
    with_input_arbiter(|arbiter| arbiter.on_hotkey_physical_poll(main_key_physically_held))
}

/// Resets all transient keyboard and pointer guards when the floating panel hides or enters standby.
pub fn reset_window_input_arbiter() {
    with_input_arbiter(WindowInputArbiter::on_window_hidden_or_standby);
}

/// Stateless bridge forwarding shell pointer events into the process-wide [`WindowInputArbiter`]
/// so DPI-scaled borderless blind-drag, text-input shielding, and click-guarding share one SSOT.
#[derive(Default)]
pub struct BlindDragTracker;

impl BlindDragTracker {
    pub fn on_mouse_down(&mut self, position: Point<Pixels>, scale_factor: f32) {
        let origin = BlindDragOrigin {
            window_x: f32::from(position.x),
            window_y: f32::from(position.y),
            screen_cursor: cursor_screen_pos(),
            visual_origin: own_window_visual_origin(),
            scale_factor,
        };
        with_input_arbiter(|arbiter| arbiter.on_shell_mouse_down(origin));
    }

    /// Finishes the current pointer press/drag cycle and returns `true` if the window was moved.
    pub fn on_mouse_up(&mut self) -> bool {
        with_input_arbiter(WindowInputArbiter::on_pointer_up)
    }

    pub fn on_mouse_move(&mut self, ev: &MouseMoveEvent, window: &mut Window) -> bool {
        let left_pressed = ev.pressed_button == Some(MouseButton::Left);
        let decision = with_input_arbiter(|arbiter| {
            arbiter.on_pointer_move(
                left_pressed,
                f32::from(ev.position.x),
                f32::from(ev.position.y),
                cursor_screen_pos(),
            )
        });
        match decision {
            BlindDragMoveDecision::Idle => false,
            BlindDragMoveDecision::MoveVisualTo { x, y } => {
                let _ = move_own_window_visual_to(x, y);
                true
            }
            BlindDragMoveDecision::StartNativeDrag => {
                begin_native_window_drag();
                window.start_window_move();
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipboardx_model::WindowInputPhase;
    use gpui_kit::point;

    #[test]
    fn shared_arbiter_bridge_coordinates_blind_drag_shield_and_hotkey_hold() {
        reset_window_input_arbiter();
        assert!(!is_blind_dragging());
        assert!(!was_blind_drag_consumed());
        assert!(with_input_arbiter(|a| a.allows_search_focus()));

        // Arm hotkey hold -> search focus blocked and 'v' repeats swallowed.
        assert!(arm_hotkey_hold("Alt+V"));
        assert!(is_hotkey_held());
        assert!(!with_input_arbiter(|a| a.allows_search_focus()));
        assert_eq!(
            handle_hotkey_key_down("v"),
            HotkeyKeyDecision::SwallowRepeat
        );
        assert!(poll_hotkey_physical_release(false));
        assert!(!is_hotkey_held());
        assert!(with_input_arbiter(|a| a.allows_search_focus()));

        // Simulate DPI-scaled drag via arbiter bridge and verify consumption stays armed until next press.
        with_input_arbiter(|a| {
            a.on_shell_mouse_down(BlindDragOrigin {
                window_x: 10.0,
                window_y: 10.0,
                screen_cursor: Some((100, 100)),
                visual_origin: Some((90, 90)),
                scale_factor: 1.0,
            });
            assert_eq!(
                a.on_pointer_move(true, 16.0, 10.0, Some((106, 100))),
                BlindDragMoveDecision::MoveVisualTo { x: 96, y: 90 }
            );
        });
        assert!(is_blind_dragging());
        assert!(was_blind_drag_consumed());

        let mut tracker = BlindDragTracker;
        assert!(tracker.on_mouse_up());
        assert!(!is_blind_dragging());
        assert!(was_blind_drag_consumed());

        // Next fresh mouse press clears consumption and any stale text-input shield.
        with_input_arbiter(WindowInputArbiter::on_text_input_mouse_down);
        assert_eq!(
            with_input_arbiter(|a| a.phase()),
            WindowInputPhase::TextInputShielded
        );
        tracker.on_mouse_down(point(px(40.0), px(60.0)), 1.0);
        assert_eq!(
            with_input_arbiter(|a| a.phase()),
            WindowInputPhase::BlindDragArmed
        );
        assert!(!was_blind_drag_consumed());

        reset_window_input_arbiter();
    }

    #[test]
    fn all_embedded_svg_icons_and_settings_tab_icons_load_cleanly() {
        for tab in clipboardx_model::SettingsTab::ALL {
            let icon = AppIcon::for_settings_tab(*tab);
            let loaded = AppAssets.load(icon.asset_path());
            assert!(loaded.is_ok(), "failed loading icon for {tab:?}");
            let bytes = loaded.ok().flatten();
            assert!(bytes.is_some(), "missing svg bytes for {tab:?}");
        }
        for &(path, bytes) in APP_SVG_ASSETS {
            assert!(
                bytes.starts_with(b"<svg"),
                "embedded asset {path} must be a valid SVG document"
            );
            let loaded = AppAssets.load(path).ok().flatten();
            assert!(loaded.is_some(), "AppAssets failed to resolve {path}");
        }
    }
}
