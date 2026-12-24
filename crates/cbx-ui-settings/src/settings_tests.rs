use super::*;

#[test]
fn hotkey_recorder_rejects_bare_letters_and_normalizes_valid_combos() {
    let bare = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers::default(),
        key: "v".to_owned(),
        key_char: Some("v".to_owned()),
    };
    assert_eq!(
        format_recorded_hotkey(&bare, &platform_valid_spec),
        RecordedHotkeyOutcome::MissingModifier
    );

    let mod_only = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers {
            control: true,
            ..Default::default()
        },
        key: "control".to_owned(),
        key_char: None,
    };
    assert_eq!(
        format_recorded_hotkey(&mod_only, &platform_valid_spec),
        RecordedHotkeyOutcome::IgnoreModifierOnly
    );

    let combo = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        },
        key: "\\".to_owned(),
        key_char: None,
    };
    assert_eq!(
        format_recorded_hotkey(&combo, &platform_valid_spec),
        RecordedHotkeyOutcome::Valid("Ctrl+Shift+\\".to_owned())
    );

    let fn_key = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers::default(),
        key: "f9".to_owned(),
        key_char: None,
    };
    assert_eq!(
        format_recorded_hotkey(&fn_key, &platform_valid_spec),
        RecordedHotkeyOutcome::Valid("F9".to_owned())
    );

    let unsupported = gpui_kit::Keystroke {
        modifiers: gpui_kit::Modifiers {
            alt: true,
            ..Default::default()
        },
        key: "media_play".to_owned(),
        key_char: None,
    };
    assert_eq!(
        format_recorded_hotkey(&unsupported, &platform_valid_spec),
        RecordedHotkeyOutcome::Unsupported("media_play".to_owned())
    );
}

fn platform_valid_spec(spec: &str) -> bool {
    cbx_platform_shared::parse_hotkey(spec).is_ok()
}
