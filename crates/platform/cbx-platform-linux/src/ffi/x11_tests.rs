use super::*;

#[test]
fn counterexample_x11_error_filter_never_swallows_foreign_displays_or_bad_length() {
    let fake_owned = std::ptr::without_provenance_mut::<c_void>(0xCB10_0001);
    let fake_foreign = std::ptr::without_provenance_mut::<c_void>(0x9999_0002);

    register_owned_x11_display(fake_owned);
    assert!(is_owned_x11_display(fake_owned));
    assert!(!is_owned_x11_display(fake_foreign));

    // Benign transient errors on ClipboardX's own Display* are absorbed.
    for benign in [3u8, 5, 8, 9, 10] {
        assert!(should_swallow_x11_async_error(true, benign));
        // Same errors on GPUI/foreign Display* connections MUST NOT be swallowed!
        assert!(!should_swallow_x11_async_error(false, benign));
    }

    // BadLength(16) and BadValue(2) are protocol framing bugs and MUST NEVER be swallowed!
    assert!(!should_swallow_x11_async_error(true, 16));
    assert!(!should_swallow_x11_async_error(true, 2));

    unregister_owned_x11_display(fake_owned);
    assert!(!is_owned_x11_display(fake_owned));
}
