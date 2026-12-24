//! Native replay helpers for printable characters captured before an IME-capable search input
//! received focus.

use cbx_domain::PlatformError;
use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, VIRTUAL_KEY, VK_LSHIFT, VK_SHIFT};

use super::{make_keyboard_input, panel_search_char_to_vk_shift, send_batch_recovering_on_partial};
use crate::ffi::win32_hwnd::is_vk_down;

/// Builds the Win32 key sequence for replaying a printable passive-search character; when Shift
/// is required and not already physically held, it is pressed before and released after the key.
pub(crate) fn build_search_char_inputs(ch: char, shift_already_down: bool) -> Option<Vec<INPUT>> {
    let (vk, needs_shift) = panel_search_char_to_vk_shift(ch)?;
    let vk = VIRTUAL_KEY(vk as u16);
    let mut inputs = Vec::with_capacity(4);
    let synth_shift = needs_shift && !shift_already_down;
    if synth_shift {
        inputs.push(make_keyboard_input(VK_LSHIFT, false));
    }
    inputs.push(make_keyboard_input(vk, false));
    inputs.push(make_keyboard_input(vk, true));
    if synth_shift {
        inputs.push(make_keyboard_input(VK_LSHIFT, true));
    }
    Some(inputs)
}

/// Replays a printable search character through `SendInput` after the panel owns foreground focus
/// so the active OS IME can compose the first keystroke.
pub(crate) fn send_search_char_tap(ch: char) -> Option<Result<(), PlatformError>> {
    let shift_down = is_vk_down(i32::from(VK_SHIFT.0));
    let inputs = build_search_char_inputs(ch, shift_down)?;
    if let Err(sent) = send_batch_recovering_on_partial(&inputs) {
        return Some(Err(PlatformError::input_simulation(format!(
            "SendInput(passive search char {ch:?}) injected {sent}/{} events",
            inputs.len()
        ))));
    }
    Some(Ok(()))
}

/// Unassigned virtual key (`0xE8`) used to make ClipboardX the source of the latest input event.
const VK_FOREGROUND_UNLOCK: VIRTUAL_KEY = VIRTUAL_KEY(0xE8);

/// Injects a press and release of an unassigned virtual key. Windows lets the process that
/// produced the latest input event take the foreground, and applications ignore this key; our own
/// hook passes it because it carries the ClipboardX marker.
pub(crate) fn send_foreground_unlock_key() -> bool {
    let inputs = [
        make_keyboard_input(VK_FOREGROUND_UNLOCK, false),
        make_keyboard_input(VK_FOREGROUND_UNLOCK, true),
    ];
    send_batch_recovering_on_partial(&inputs).is_ok()
}
