//! Headless GPUI regression coverage for `bento_switch_card` keyboard activation and
//! accessibility Click action wiring (RES-008).

use std::cell::Cell;
use std::rc::Rc;

use cbx_domain::ThemeId;
use cbx_ui_primitives::{ThemePalette, bento_switch_card};
use gpui_kit::{
    AppContext, Context, IntoElement, ParentElement, Render, Styled, TestAppContext,
    VisualTestContext, Window, div, px, size,
};

struct SwitchHarness {
    clicks: Rc<Cell<u32>>,
    enabled: bool,
}

impl Render for SwitchHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<'_, Self>) -> impl IntoElement {
        let palette = ThemePalette::from_theme_id(ThemeId::ZedOneDark);
        let clicks = Rc::clone(&self.clicks);
        div().size_full().child(bento_switch_card(
            "switch-under-test",
            "Clipboard sound",
            "Play cue",
            self.enabled,
            false,
            1.0,
            &palette,
            move |_ev, _win, _cx| {
                clicks.set(clicks.get() + 1);
            },
        ))
    }
}

#[cfg_attr(
    not(debug_assertions),
    ignore = "GPUI debug selectors stripped in release"
)]
#[gpui_kit::test]
fn counterexample_bento_switch_card_activates_from_keyboard_enter_and_space(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::init);
    let clicks = Rc::new(Cell::new(0));
    let clicks_for_view = Rc::clone(&clicks);
    let handle = cx.open_window(size(px(420.0), px(120.0)), move |window, cx| {
        let view = cx.new(|_cx| SwitchHarness {
            clicks: clicks_for_view,
            enabled: false,
        });
        gpui_kit::base::Root::new(view, window, cx).bg(gpui_kit::transparent_black())
    });
    let mut vcx = VisualTestContext::from_window(handle.into(), cx);
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();

    // Mouse click focuses the switch card and activates it once.
    let bounds = vcx
        .debug_bounds("switch-under-test")
        .expect("switch card must have rendered bounds");
    vcx.simulate_mouse_down(
        bounds.center(),
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    vcx.simulate_mouse_up(
        bounds.center(),
        gpui_kit::MouseButton::Left,
        gpui_kit::Modifiers::none(),
    );
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    assert_eq!(clicks.get(), 1, "mouse click must activate the switch");

    // The card is a tab stop: Tab moves keyboard focus onto it.
    vcx.simulate_keystrokes("tab");
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        let _ = window.draw(cx);
    });
    vcx.run_until_parked();
    let focused_after_tab = vcx.update(|window, cx| window.focused(cx).is_some());
    assert!(
        focused_after_tab,
        "Tab must move keyboard focus onto the switch card"
    );

    // Keyboard activation: Enter and Space on the focused switch must both trigger on_click.
    vcx.simulate_keystrokes("enter");
    vcx.run_until_parked();
    assert_eq!(clicks.get(), 2, "Enter on focused switch must activate it");
    vcx.simulate_keystrokes("space");
    vcx.run_until_parked();
    assert_eq!(clicks.get(), 3, "Space on focused switch must activate it");
}
