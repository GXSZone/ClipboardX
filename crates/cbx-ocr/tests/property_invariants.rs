use std::io::BufReader;
use std::path::Path;

use cbx_ocr::{read_bounded_line, validate_plugin_executable, write_base64_streaming};
use proptest::prelude::*;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// INV-17.2: Any traversal, absolute, drive-prefixed, colon, or NUL executable path is rejected.
    #[test]
    fn validate_plugin_executable_rejects_escape_paths(
        bad in prop_oneof![
            Just("".to_owned()),
            Just("   ".to_owned()),
            Just("../worker".to_owned()),
            Just("bin/../../sh".to_owned()),
            Just("/usr/bin/sh".to_owned()),
            Just("\\Windows\\System32\\cmd.exe".to_owned()),
            Just("C:\\Windows\\cmd.exe".to_owned()),
            Just("bin/worker\0.exe".to_owned()),
            Just("./worker".to_owned()),
            "[a-z]{1,6}/\\.\\./[a-z]{1,6}",
        ]
    ) {
        let dir = Path::new("plugins/rapidocr");
        prop_assert!(validate_plugin_executable(dir, &bad).is_err());
    }

    /// INV-17.1: `read_bounded_line` never reads or allocates past `max_bytes`.
    #[test]
    fn read_bounded_line_strictly_enforces_memory_ceiling(
        line in "[a-zA-Z0-9 ]{0,256}",
        max_bytes in 1usize..=256,
    ) {
        let with_nl = format!("{line}\n");
        let mut reader = BufReader::new(with_nl.as_bytes());
        let res = read_bounded_line(&mut reader, max_bytes);
        if with_nl.len() <= max_bytes {
            let line_opt = res.ok().flatten();
            prop_assert_eq!(line_opt.as_deref(), Some(with_nl.as_str()));
        } else {
            prop_assert!(res.is_err());
        }
    }

    /// INV-17.1: `write_base64_streaming` outputs exact RFC 4648 length & alphabet for all inputs.
    #[test]
    fn streaming_base64_matches_rfc4648_length_and_alphabet(
        data in prop::collection::vec(any::<u8>(), 0..1024),
    ) {
        let mut out = Vec::new();
        let res = write_base64_streaming(&mut out, &data);
        prop_assert!(res.is_ok());
        let expected_len = data.len().div_ceil(3) * 4;
        prop_assert_eq!(out.len(), expected_len);
        let valid_alphabet = out
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
        prop_assert!(valid_alphabet);
    }
}
