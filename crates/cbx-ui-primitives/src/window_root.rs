//! Lightweight frameless window root bypassing `gpui-component`'s `WindowState` / `WindowBorder`.
//!
//! Keeps Wayland windows strictly on `WindowDecorations::Client` with zero client inset so
//! compositors that implement `xdg-decoration-unstable-v1` (KDE KWin, Hyprland, Sway) never draw
//! server-side titlebars or borders, while eliminating the unwanted 20px Linux CSD inset and four
//! unused overlay entities per popup window across all platforms.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::base::{TextSelection, TextSelectionLayer, active_focus_trap};
use gpui_kit::component::ActiveTheme;
use gpui_kit::{
    Action, AnyView, App, ClipboardItem, Context, Corners, Global, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Pixels, Render, Styled, Subscription, Window, actions, div, px,
};

actions!(cbx_window_root, [TabNext, TabPrev, CopySelection]);

const WINDOW_ROOT_KEY_CONTEXT: &str = "CbxWindowRoot";

type SelectionCopyHandler = Rc<dyn Fn(String)>;

thread_local! {
    static SELECTION_COPY_HANDLER: RefCell<Option<SelectionCopyHandler>> = const { RefCell::new(None) };
}

/// Installs the host clipboard handler used for window-level text selection copies so they share
/// the app's self-write suppression and copy-cue feedback instead of bypassing it.
pub fn set_selection_copy_handler(handler: Option<SelectionCopyHandler>) {
    SELECTION_COPY_HANDLER.with(|slot| {
        *slot.borrow_mut() = handler;
    });
}

#[derive(Default)]
struct WindowRootKeyBindingsInstalled;
impl Global for WindowRootKeyBindingsInstalled {}

/// Registers global key bindings for [`BorderlessWindowRoot`] once per GPUI application.
pub fn init_borderless_window_root_keybindings(cx: &mut App) {
    if cx.has_global::<WindowRootKeyBindingsInstalled>() {
        return;
    }
    cx.set_global(WindowRootKeyBindingsInstalled);
    cx.bind_keys([
        KeyBinding::new("tab", TabNext, Some(WINDOW_ROOT_KEY_CONTEXT)),
        KeyBinding::new("shift-tab", TabPrev, Some(WINDOW_ROOT_KEY_CONTEXT)),
        KeyBinding::new("ctrl-c", CopySelection, Some(WINDOW_ROOT_KEY_CONTEXT)),
        KeyBinding::new("cmd-c", CopySelection, Some(WINDOW_ROOT_KEY_CONTEXT)),
    ]);
}

fn advance_focus(window: &mut Window, cx: &mut App, advance: fn(&mut Window, &mut App)) {
    let Some(container) = active_focus_trap(window, cx) else {
        advance(window, cx);
        return;
    };

    advance(window, cx);
    let mut visited = Vec::new();
    while !container.contains_focused(window, cx) {
        let focused = window.focused(cx);
        if visited.contains(&focused) {
            container.focus(window, cx);
            break;
        }
        visited.push(focused);
        advance(window, cx);
    }
}

/// Minimal transparent window root shared by every borderless ClipboardX window.
pub struct BorderlessWindowRoot {
    view: AnyView,
    corner_radii: Corners<Pixels>,
    _unfocused_tab: Subscription,
}

impl BorderlessWindowRoot {
    /// Creates a transparent borderless window root with zero client inset.
    pub fn new(view: impl Into<AnyView>, window: &mut Window, cx: &mut Context<'_, Self>) -> Self {
        init_borderless_window_root_keybindings(cx);
        window.set_client_inset(px(0.0));
        let window_handle = window.window_handle();
        let unfocused_tab = cx.observe_keystrokes(move |_, event, window, cx| {
            if event.action.is_some()
                || window.window_handle() != window_handle
                || window.focused(cx).is_some()
            {
                return;
            }
            let bound_to = |action: &dyn Action, cx: &App| {
                cx.key_bindings()
                    .borrow()
                    .bindings_for_action(action)
                    .any(|binding| {
                        binding.match_keystrokes(std::slice::from_ref(&event.keystroke))
                            == Some(false)
                    })
            };
            if bound_to(&TabNext, cx) {
                advance_focus(window, cx, Window::focus_next);
            } else if bound_to(&TabPrev, cx) {
                advance_focus(window, cx, Window::focus_prev);
            }
        });
        Self {
            view: view.into(),
            corner_radii: Corners::default(),
            _unfocused_tab: unfocused_tab,
        }
    }

    /// Sets uniform logical corner radii reported to Wayland compositors for rounded transparency.
    pub fn corner_radius(mut self, radius_logical: f32) -> Self {
        self.corner_radii = Corners::all(px(radius_logical.max(0.0)));
        self
    }

    /// Returns the mounted inner application view.
    pub fn view(&self) -> &AnyView {
        &self.view
    }

    fn on_action_tab(&mut self, _: &TabNext, window: &mut Window, cx: &mut Context<'_, Self>) {
        advance_focus(window, cx, Window::focus_next);
    }

    fn on_action_tab_prev(&mut self, _: &TabPrev, window: &mut Window, cx: &mut Context<'_, Self>) {
        advance_focus(window, cx, Window::focus_prev);
    }

    fn on_action_copy(
        &mut self,
        _: &CopySelection,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let text = TextSelection::selected_text(window, cx);
        if text.trim().is_empty() {
            cx.propagate();
            return;
        }
        let handler = SELECTION_COPY_HANDLER.with(|slot| slot.borrow().clone());
        if let Some(handler) = handler {
            handler(text);
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }
}

impl Render for BorderlessWindowRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        window.set_rem_size(cx.theme().font_size);
        window.set_client_inset(px(0.0));
        window.set_client_corner_radii(self.corner_radii);

        div()
            .id("clipboardx-window-root")
            .key_context(WINDOW_ROOT_KEY_CONTEXT)
            .on_action(cx.listener(Self::on_action_tab))
            .on_action(cx.listener(Self::on_action_tab_prev))
            .on_action(cx.listener(Self::on_action_copy))
            .relative()
            .size_full()
            .bg(gpui_kit::transparent_black())
            .font_family(cx.theme().font_family.clone())
            .text_color(cx.theme().foreground)
            .child(TextSelectionLayer)
            .child(self.view.clone())
    }
}
