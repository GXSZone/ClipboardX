//! Panic-catching parser isolation bulkhead protecting the engine worker and main process
//! from panics triggered while inspecting or decoding untrusted clipboard and import bytes.

use std::panic::{AssertUnwindSafe, catch_unwind};

use cbx_domain::ClipboardXError;

/// Executes an untrusted payload parsing or decoding closure inside an unwind bulkhead.
///
/// Any internal panic is caught, logged with redacted stage metadata only (never logging
/// raw clipboard plaintext or binary payloads), and converted into a structured
/// [`ClipboardXError::Validation`] error.
pub fn run_isolated_parser<T, F>(stage: &'static str, op: F) -> Result<T, ClipboardXError>
where
    F: FnOnce() -> T,
{
    match catch_unwind(AssertUnwindSafe(op)) {
        Ok(output) => Ok(output),
        Err(_) => {
            tracing::warn!(
                stage,
                "isolated parser bulkhead caught panic on untrusted input"
            );
            Err(ClipboardXError::validation(format!(
                "untrusted payload parser fault in {stage}"
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulkhead_returns_value_when_parser_succeeds() {
        let res = run_isolated_parser("unit_ok_stage", || 42usize);
        assert_eq!(res, Ok(42));
    }

    #[test]
    fn bulkhead_catches_simulated_untrusted_parser_unwind_without_crashing_thread() {
        let res: Result<usize, ClipboardXError> =
            run_isolated_parser("simulated_malformed_decoder", || {
                let empty: &[u8] = &[];
                let idx = std::hint::black_box(3usize);
                usize::from(empty[idx])
            });

        assert_eq!(
            res,
            Err(ClipboardXError::validation(
                "untrusted payload parser fault in simulated_malformed_decoder".to_owned()
            ))
        );
    }

    #[test]
    fn counterexample_workspace_release_profile_keeps_unwind_enabled_for_parser_bulkhead() {
        let root_manifest =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let content = std::fs::read_to_string(&root_manifest).unwrap_or_default();
        assert!(
            !content.lines().any(|line| {
                let trimmed = line.trim();
                !trimmed.starts_with('#') && trimmed == r#"panic = "abort""#
            }),
            "workspace [profile.release] must not set panic = \"abort\" because catch_unwind parser bulkheads require unwinding"
        );
    }
}
