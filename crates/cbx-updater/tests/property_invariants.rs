use std::cmp::Ordering;

use cbx_updater::{SemVer, is_newer_semver, parse_semver, sanitize_version_token};
use proptest::prelude::*;

fn arb_semver_string() -> impl Strategy<Value = String> {
    let pre = prop_oneof![
        Just(String::new()),
        (0u32..=30).prop_map(|n| format!("-alpha.{n}")),
        (0u32..=30).prop_map(|n| format!("-beta.{n}")),
        (0u32..=30).prop_map(|n| format!("-rc.{n}")),
        Just("-beta.2".to_owned()),
        Just("-beta.10".to_owned()),
    ];
    let build = prop_oneof![Just(String::new()), Just("+build.123".to_owned())];
    (any::<bool>(), 0u64..=5, 0u64..=10, 0u64..=20, pre, build).prop_map(
        |(v_prefix, maj, min, pat, pre, build)| {
            let p = if v_prefix { "v" } else { "" };
            format!("{p}{maj}.{min}.{pat}{pre}{build}")
        },
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// SemVer 2.0.0 strict total-order axioms (reflexivity, antisymmetry, transitivity)
    /// plus `+build` metadata irrelevance and `beta.10 > beta.2`.
    #[test]
    fn semver_ordering_obeys_total_order_axioms(
        a_s in arb_semver_string(),
        b_s in arb_semver_string(),
        c_s in arb_semver_string(),
    ) {
        let a = parse_semver(&a_s).ok_or_else(|| TestCaseError::fail("parse a failed"))?;
        let b = parse_semver(&b_s).ok_or_else(|| TestCaseError::fail("parse b failed"))?;
        let c = parse_semver(&c_s).ok_or_else(|| TestCaseError::fail("parse c failed"))?;

        prop_assert_eq!(a.cmp(&a), Ordering::Equal);
        prop_assert_eq!(a.cmp(&b), b.cmp(&a).reverse());
        if a <= b && b <= c {
            prop_assert!(a <= c);
        }

        // Build metadata must never affect precedence.
        let a_with_build = parse_semver(&format!("{a_s}+extra.meta"));
        if !a_s.contains('+') {
            prop_assert_eq!(a_with_build, Some(a));
        }
    }

    /// Numeric pre-release segments always compare numerically (never lexicographically).
    #[test]
    fn semver_numeric_prerelease_compares_by_value(
        maj in 0u64..=10,
        min in 0u64..=10,
        pat in 0u64..=10,
        n1 in 0u64..=1000,
        n2 in 0u64..=1000,
    ) {
        let v1 = format!("v{maj}.{min}.{pat}-beta.{n1}");
        let v2 = format!("v{maj}.{min}.{pat}-beta.{n2}");
        prop_assert_eq!(is_newer_semver(&v1, &v2), n1 > n2);
        // Stable release is always strictly newer than any pre-release of the same core version.
        let stable = format!("v{maj}.{min}.{pat}");
        prop_assert!(is_newer_semver(&stable, &v1));
        prop_assert!(!is_newer_semver(&v1, &stable));
    }

    /// INV-16A: Any traversal, slash, newline, NUL, or empty version token is rejected.
    #[test]
    fn sanitize_version_token_blocks_traversal_and_control_injection(
        bad in prop_oneof![
            Just("".to_owned()),
            Just("   ".to_owned()),
            Just("../../pwn".to_owned()),
            Just("1.0.0/../../etc".to_owned()),
            Just("1.0.0\\evil".to_owned()),
            Just("1.0.0\nplatform".to_owned()),
            Just("1.0.0\0bin".to_owned()),
            "[a-z0-9.]{0,8}\\.\\.[a-z0-9./\\\\]{0,8}",
        ]
    ) {
        prop_assert!(sanitize_version_token(&bad).is_err());
    }
}

#[test]
fn semver_handles_classic_beta_10_gt_beta_2_regression() {
    assert!(is_newer_semver("v0.8.0-beta.10", "v0.8.0-beta.2"));
    assert!(!is_newer_semver("v0.8.0-beta.2", "v0.8.0-beta.10"));
    assert!(parse_semver("0.8.0-beta.10") > parse_semver("0.8.0-beta.2"));
    let parsed: Option<SemVer> = parse_semver("v1.2.3+20261205");
    assert_eq!(parsed, parse_semver("1.2.3"));
}
