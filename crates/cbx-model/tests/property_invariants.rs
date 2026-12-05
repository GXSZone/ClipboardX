use cbx_model::{
    BlobHash, RgbHex, VaultEntryId, VaultSecretDetail, WindowInputArbiter,
    blind_drag_threshold_sq_phys,
};
use proptest::prelude::*;
use zeroize::Zeroizing;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn blob_hash_hex_roundtrips_for_all_32_byte_digests(bytes in any::<[u8; 32]>()) {
        let h = BlobHash(bytes);
        let hex = h.to_hex();
        prop_assert_eq!(hex.len(), 64);
        prop_assert_eq!(BlobHash::from_hex(&hex), Some(h));
        prop_assert_eq!(BlobHash::from_hex(&hex.to_ascii_uppercase()), Some(h));
    }

    #[test]
    fn rgb_hex_roundtrips_and_wcag_contrast_is_symmetric_and_bounded(
        a in 0u32..=0xFF_FFFF,
        b in 0u32..=0xFF_FFFF,
    ) {
        let ca = RgbHex(a);
        let cb = RgbHex(b);
        let hex = ca.to_hex_string();
        prop_assert_eq!(RgbHex::parse_hex(&hex), Some(ca));
        let r_ab = ca.contrast_ratio(cb);
        let r_ba = cb.contrast_ratio(ca);
        prop_assert!((r_ab - r_ba).abs() < 1e-4);
        prop_assert!((1.0..=21.01).contains(&r_ab));
    }

    #[test]
    fn blind_drag_threshold_is_bounded_and_monotonic_across_scale_factors(
        sf1 in 1.0f32..=4.0f32,
        sf2 in 1.0f32..=4.0f32,
        wild in prop_oneof![
            Just(f32::NAN),
            Just(f32::INFINITY),
            Just(f32::NEG_INFINITY),
            -10.0f32..=20.0f32,
        ],
    ) {
        let t_wild = blind_drag_threshold_sq_phys(wild);
        prop_assert!((36..=576).contains(&t_wild));

        let (lo, hi) = if sf1 <= sf2 { (sf1, sf2) } else { (sf2, sf1) };
        prop_assert!(blind_drag_threshold_sq_phys(lo) <= blind_drag_threshold_sq_phys(hi));
    }

    #[test]
    fn vault_secret_debug_never_leaks_plaintext_password(
        pwd in "[A-Za-z0-9!@#$%^&*_-]{6,64}",
        title in "[A-Za-z0-9 ]{1,24}",
    ) {
        let detail = VaultSecretDetail {
            id: VaultEntryId(1),
            title,
            username: "user@example.com".to_owned(),
            password: Zeroizing::new(pwd.clone()),
            note: String::new(),
            auto_submit: true,
            updated_at_ms: 0,
        };
        let dbg = format!("{detail:?}");
        prop_assert!(!dbg.contains(&pwd));
    }

    #[test]
    fn window_input_arbiter_resets_cleanly_on_hide(
        key_char in prop_oneof![Just("v"), Just("V"), Just("c"), Just("x")],
    ) {
        let mut arbiter = WindowInputArbiter::new();
        let spec = format!("Alt+{key_char}");
        prop_assert!(arbiter.arm_hotkey_hold(&spec));
        prop_assert!(!arbiter.allows_search_focus());
        arbiter.on_window_hidden_or_standby();
        prop_assert!(arbiter.allows_search_focus());
        prop_assert!(!arbiter.is_blind_dragging());
    }
}
