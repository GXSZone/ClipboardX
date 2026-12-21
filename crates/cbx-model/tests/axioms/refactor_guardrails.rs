//! Refactor guardrail axioms (ratchets that only tighten). Each gate compares the
//! current tree against a registered baseline and rejects any regression; counterexample
//! self-tests prove the detectors catch the forbidden shapes.

use std::collections::BTreeSet;
use std::fs;

use crate::{strip_production_code, workspace_root};

// ---------------------------------------------------------------------------
// A1: error.rs must not grow new bare `String` payload variants
// ---------------------------------------------------------------------------

/// Variants in `cbx-model/src/error.rs` whose payload is a bare `String`. Registered baseline
/// (23 at the baseline freeze); the error-contract hardening replaces them with named variants and this list
/// shrinks. New `String` payload variants are rejected.
const ERROR_STRING_PAYLOAD_ALLOWLIST: &[&str] = &[
    "Config",
    "Validation",
    "Keyring",
    "Database",
    "Crypto",
    "BlobIo",
    "VaultKeyMismatch",
    "NotFound",
    "Conflict",
    "Clipboard",
    "AckUncertain",
    "Hotkey",
    "Tray",
    "Window",
    "InputSimulation",
    "Unsupported",
    "Unavailable",
    "Inference",
    "PluginInvalid",
    "InvalidFormat",
    "Io",
    "Network",
    "Install",
];

/// Extracts the names of enum variants that carry a single bare `String` payload from
/// comment/string-stripped production Rust source.
pub(crate) fn string_payload_variants(stripped_code: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in stripped_code.lines() {
        let trimmed = line.trim();
        let Some(open) = trimmed.find('(') else {
            continue;
        };
        let Some(close) = trimmed[open + 1..].find(')') else {
            continue;
        };
        let name = trimmed[..open].trim();
        if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        if !name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
            continue;
        }
        let payload = trimmed[open + 1..open + 1 + close].trim();
        if payload == "String" {
            found.insert(name.to_string());
        }
    }
    found
}

/// Returns the newly introduced `String` payload variants that are not in `allowlist`.
pub(crate) fn newly_introduced_string_payloads(
    stripped_code: &str,
    allowlist: &[&str],
) -> Vec<String> {
    string_payload_variants(stripped_code)
        .into_iter()
        .filter(|name| !allowlist.contains(&name.as_str()))
        .collect()
}

#[test]
fn error_model_forbids_new_bare_string_payload_variants() {
    let root = workspace_root();
    let error_path = root.join("crates/cbx-model/src/error.rs");
    let raw = fs::read_to_string(&error_path).unwrap_or_default();
    let stripped = strip_production_code(&raw);
    let introduced = newly_introduced_string_payloads(&stripped, ERROR_STRING_PAYLOAD_ALLOWLIST);
    assert!(
        introduced.is_empty(),
        "cbx-model/src/error.rs introduced new bare String payload variant(s) {introduced:?}; use a named/structured variant or add to the allowlist only with an explicit shrink plan"
    );
    // Ratchet: the current count must never exceed the registered baseline.
    let current = string_payload_variants(&stripped);
    assert!(
        current.len() <= ERROR_STRING_PAYLOAD_ALLOWLIST.len(),
        "error.rs String payload variant count grew: {} > {}",
        current.len(),
        ERROR_STRING_PAYLOAD_ALLOWLIST.len()
    );
    // Allowlist entries that were migrated away should be pruned so the list shrinks over time.
    let stale: Vec<&str> = ERROR_STRING_PAYLOAD_ALLOWLIST
        .iter()
        .copied()
        .filter(|name| !current.contains(*name))
        .collect();
    assert!(
        stale.is_empty(),
        "allowlist contains variants no longer carrying String payloads {stale:?}; shrink ERROR_STRING_PAYLOAD_ALLOWLIST"
    );
}

#[test]
fn counterexample_string_payload_detector_catches_new_variant_and_ignores_non_variants() {
    let sample = r#"
pub enum StorageError {
    Database(String),
    NotFound { id: String },
    #[error("wrapped: {0}")]
    Wrapped(Box<String>),
    Unit,
    Tuple(u32, String),
}
impl StorageError {
    fn helper(value: String) -> Self {
        Self::Database(value)
    }
}
"#;
    let stripped = strip_production_code(sample);
    let variants = string_payload_variants(&stripped);
    assert!(
        variants.contains("Database"),
        "bare String tuple variant must be detected"
    );
    assert!(
        !variants.contains("NotFound"),
        "struct-style variants are not bare tuple payloads"
    );
    assert!(
        !variants.contains("Wrapped"),
        "wrapped Box<String> is structured, not bare String"
    );
    assert!(
        !variants.contains("helper"),
        "lowercase functions are not variants"
    );
    assert!(
        !variants.contains("Tuple"),
        "multi-field tuples are not bare String payloads"
    );
    let allow = ["Database"];
    assert!(newly_introduced_string_payloads(&stripped, &allow).is_empty());
    let regressed = format!("{stripped}\n    BrandNew(String),");
    assert_eq!(
        newly_introduced_string_payloads(&regressed, &allow),
        vec!["BrandNew".to_string()]
    );
    // Items under #[cfg(test)] are ignored by production stripping.
    let with_test = format!("{sample}\n#[cfg(test)]\nmod tests {{ enum T {{ Leak(String) }} }}");
    assert!(!string_payload_variants(&strip_production_code(&with_test)).contains("Leak"));
}

// ---------------------------------------------------------------------------
// A2: facade crates must not add new glob re-exports in their lib.rs
// ---------------------------------------------------------------------------

/// Registered glob re-export baseline per crate root (`lib.rs`). These counts may only shrink as
/// modules move to explicit export lists or namespaced re-exports.
const GLOB_REEXPORT_BASELINE: &[(&str, usize)] = &[
    ("crates/cbx-model/src/lib.rs", 20),
    ("crates/cbx-shell-fsm/src/lib.rs", 9),
    ("crates/platform/cbx-platform-shared/src/lib.rs", 11),
];

/// Returns the module paths of `pub use <path>::*;` glob re-exports found in comment/string-stripped
/// source. Accepts `pub use`, multi-segment paths, and `self::` prefixes.
pub(crate) fn glob_reexport_paths(stripped_code: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in stripped_code.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("pub use ") else {
            continue;
        };
        let Some(target) = rest.strip_suffix("::*;") else {
            continue;
        };
        let target = target.trim();
        if !target.is_empty() {
            paths.push(target.to_string());
        }
    }
    paths
}

#[test]
fn facade_lib_roots_forbid_new_glob_reexports() {
    let root = workspace_root();
    for (rel, baseline) in GLOB_REEXPORT_BASELINE {
        let raw = fs::read_to_string(root.join(rel)).unwrap_or_default();
        let stripped = strip_production_code(&raw);
        let globs = glob_reexport_paths(&stripped);
        assert!(
            globs.len() <= *baseline,
            "{rel} added glob re-exports: {} > baseline {} (globs: {globs:?}); use an explicit export list or a namespaced `pub use <module>;` instead",
            globs.len(),
            baseline
        );
    }
}

#[test]
fn counterexample_glob_reexport_detector_flags_globs_and_allows_explicit_exports() {
    let sample = r#"
pub use alpha::*;
pub use beta::gamma::*;
pub use self::delta::*;
pub use epsilon::{One, Two};
pub use zeta;
// pub use commented::*;
const DOC: &str = "pub use fake::*";
fn helper() { let _ = 1; }
"#;
    let stripped = strip_production_code(sample);
    let globs = glob_reexport_paths(&stripped);
    assert_eq!(
        globs,
        vec![
            "alpha".to_string(),
            "beta::gamma".to_string(),
            "self::delta".to_string()
        ]
    );
    // Explicit lists and plain module re-exports are not globs.
    assert!(!globs.iter().any(|p| p.contains("epsilon") || p == "zeta"));
    // A newly added glob exceeds a one-entry baseline.
    let mut regressed = stripped;
    regressed.push_str("\npub use omega::*;\n");
    assert!(glob_reexport_paths(&regressed).len() > 1);
}
