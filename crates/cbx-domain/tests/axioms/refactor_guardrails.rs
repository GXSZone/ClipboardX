//! Refactor guardrail axioms (ratchets that only tighten). Each gate compares the
//! current tree against a registered baseline and rejects any regression; counterexample
//! self-tests prove the detectors catch the forbidden shapes.

use std::collections::BTreeSet;
use std::fs;

use crate::{collect_rs_files, strip_production_code, workspace_root};

// ---------------------------------------------------------------------------
// A1: error.rs must not grow new bare `String` payload variants
// ---------------------------------------------------------------------------

/// Variants in `cbx-domain/src/error.rs` whose payload is a bare `String`. The error contract now
/// carries structured [`ErrorDetail`] payloads everywhere, so the allowlist is empty; any new bare
/// `String` payload variant is rejected.
const ERROR_STRING_PAYLOAD_ALLOWLIST: &[&str] = &[];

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
    let error_path = root.join("crates/cbx-domain/src/error.rs");
    let raw = fs::read_to_string(&error_path).unwrap_or_default();
    let stripped = strip_production_code(&raw);
    let introduced = newly_introduced_string_payloads(&stripped, ERROR_STRING_PAYLOAD_ALLOWLIST);
    assert!(
        introduced.is_empty(),
        "cbx-domain/src/error.rs introduced new bare String payload variant(s) {introduced:?}; use a named/structured variant or add to the allowlist only with an explicit shrink plan"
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

/// Registered glob re-export baseline per crate root (`lib.rs`). All three facade roots now use
/// explicit export lists, so the baseline is zero and any new glob is rejected.
const GLOB_REEXPORT_BASELINE: &[(&str, usize)] = &[
    ("crates/cbx-domain/src/lib.rs", 0),
    ("crates/cbx-shell-fsm/src/lib.rs", 0),
    ("crates/platform/cbx-platform-shared/src/lib.rs", 0),
];

/// Facade crates whose production sources must not use glob re-exports anywhere (module-level
/// `pub use ...::*;` included). Explicit export lists keep every public name reviewable.
const GLOB_FREE_CRATES: &[&str] = &[
    "cbx-domain",
    "cbx-shell-fsm",
    "platform/cbx-platform-shared",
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
fn facade_crates_forbid_glob_reexports_in_any_production_module() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for krate in GLOB_FREE_CRATES {
        let mut files = Vec::new();
        collect_rs_files(&root.join("crates").join(krate).join("src"), &mut files);
        for file in files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.contains("/tests/")
                || rel.ends_with("_tests.rs")
                || rel.ends_with("tests.rs")
                || rel.ends_with("test_hooks.rs")
            {
                continue;
            }
            let raw = fs::read_to_string(&file).unwrap_or_default();
            let stripped = strip_production_code(&raw);
            for glob in glob_reexport_paths(&stripped) {
                violations.push(format!("{rel}: pub use {glob}::*;"));
            }
        }
    }
    assert!(
        violations.is_empty(),
        "facade crates must use explicit re-export lists instead of globs:\n{}",
        violations.join("\n")
    );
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

// ---------------------------------------------------------------------------
// A3: core persistence/sync/update/ocr/engine crates must not add new discarded Results
// ---------------------------------------------------------------------------

/// Crates whose production code must not add new `let _ = ` / `.ok();` discards.
const SWALLOW_GUARDED_CRATES: &[&str] = &[
    "cbx-config",
    "cbx-content",
    "cbx-storage",
    "cbx-sync",
    "cbx-updater",
    "cbx-ocr",
    "cbx-engine",
];

/// Counts `let _ = ` and `.ok();` occurrences in stripped production source.
pub(crate) fn count_discarded_results(stripped_prod: &str) -> (usize, usize) {
    let let_count = stripped_prod.matches("let _ = ").count();
    let ok_count = stripped_prod.matches(".ok();").count();
    (let_count, ok_count)
}

/// Returns relative paths (forward slashes) of production `.rs` files in `crate_dir`.
fn production_rs_files(crate_dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    collect_rs_files(&crate_dir.join("src"), &mut files);
    files.retain(|p| {
        let rel = p.to_string_lossy().replace('\\', "/");
        !rel.contains("/tests/")
            && !rel.ends_with("_tests.rs")
            && !rel.ends_with("tests.rs")
            && !rel.ends_with("test_hooks.rs")
    });
    files
}

/// Prints the current per-file discard baseline for core crates; used only to regenerate the
/// registered baseline list below when a Phase 2 cleanup intentionally lowers counts.
#[test]
#[ignore = "maintenance helper: prints per-file discard baseline for core crates"]
fn print_discard_baseline_for_core_crates() {
    let root = workspace_root();
    for krate in SWALLOW_GUARDED_CRATES {
        for file in production_rs_files(&root.join("crates").join(krate)) {
            let raw = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&raw);
            let (lets, oks) = count_discarded_results(&prod);
            if lets > 0 || oks > 0 {
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .replace('\\', "/");
                println!("    (\"{rel}\", {lets}, {oks}),");
            }
        }
    }
}

/// Registered per-file production-region discard baseline `(relative path, let _ = count, .ok(); count)`.
/// A file may only keep or lower its registered counts; a new file with discards or a raised count fails.
const DISCARD_BASELINE: &[(&str, usize, usize)] = &[
    ("crates/cbx-content/src/image_codec.rs", 0, 1),
    ("crates/cbx-storage/src/history_formats.rs", 2, 0),
    ("crates/cbx-storage/src/history_repo.rs", 1, 0),
    ("crates/cbx-storage/src/history_sync_apply.rs", 0, 1),
    ("crates/cbx-sync/src/cache.rs", 3, 0),
    ("crates/cbx-sync/src/lan_drop/http.rs", 19, 0),
    ("crates/cbx-sync/src/lan_drop/mod.rs", 8, 0),
    ("crates/cbx-sync/src/qr.rs", 1, 0),
    ("crates/cbx-sync/src/status.rs", 1, 0),
    ("crates/cbx-sync/src/webdav.rs", 4, 0),
    ("crates/cbx-updater/src/tarball.rs", 3, 0),
    ("crates/cbx-updater/src/installer.rs", 2, 0),
    ("crates/cbx-updater/src/lifecycle.rs", 0, 1),
    ("crates/cbx-updater/src/macos_bundle.rs", 4, 1),
    ("crates/cbx-updater/src/macos_stage.rs", 6, 0),
    ("crates/cbx-updater/src/macos_verify.rs", 3, 0),
    ("crates/cbx-ocr/src/archive_gate.rs", 11, 0),
    ("crates/cbx-ocr/src/catalog.rs", 8, 0),
    ("crates/cbx-ocr/src/installer.rs", 10, 2),
    ("crates/cbx-ocr/src/plugin.rs", 11, 0),
    ("crates/cbx-config/src/config.rs", 1, 0),
    ("crates/cbx-config/src/paths.rs", 0, 2),
    ("crates/cbx-config/src/storage_migration.rs", 14, 0),
    ("crates/cbx-content/src/inspector.rs", 2, 0),
    ("crates/cbx-content/src/semantic.rs", 1, 0),
    ("crates/cbx-engine/src/actor.rs", 9, 0),
    ("crates/cbx-engine/src/archive.rs", 2, 0),
    ("crates/cbx-engine/src/coalescer.rs", 2, 0),
    ("crates/cbx-engine/src/engine/mod.rs", 5, 0),
    ("crates/cbx-engine/src/engine/mutations.rs", 11, 0),
    ("crates/cbx-engine/src/engine/vault.rs", 1, 0),
    ("crates/cbx-engine/src/hot_index.rs", 8, 0),
    ("crates/cbx-engine/src/image_staging.rs", 2, 0),
    ("crates/cbx-engine/src/service_sync.rs", 2, 0),
];

/// Returns violations for one crate's production files against the registered baseline.
pub(crate) fn discard_regressions_for_crate(
    crate_name: &str,
    files: &[(String, usize, usize)],
    baseline: &[(&str, usize, usize)],
) -> Vec<String> {
    let mut violations = Vec::new();
    for (rel, lets, oks) in files {
        if *lets == 0 && *oks == 0 {
            continue;
        }
        match baseline.iter().find(|(b_rel, _, _)| b_rel == rel) {
            Some((_, b_lets, b_oks)) => {
                if lets > b_lets || oks > b_oks {
                    violations.push(format!(
                        "{crate_name}: {rel} raised discarded results to let _ = {lets} / .ok(); {oks} (baseline {b_lets} / {b_oks})"
                    ));
                }
            }
            None => violations.push(format!(
                "{crate_name}: {rel} introduces discarded results let _ = {lets} / .ok(); {oks} in a file with no registered baseline"
            )),
        }
    }
    violations
}

#[test]
fn core_crates_forbid_new_discarded_results() {
    let root = workspace_root();
    let mut violations = Vec::new();
    for krate in SWALLOW_GUARDED_CRATES {
        let mut per_file = Vec::new();
        for file in production_rs_files(&root.join("crates").join(krate)) {
            let raw = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&raw);
            let (lets, oks) = count_discarded_results(&prod);
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            per_file.push((rel, lets, oks));
        }
        violations.extend(discard_regressions_for_crate(
            krate,
            &per_file,
            DISCARD_BASELINE,
        ));
    }
    assert!(
        violations.is_empty(),
        "core crates must not add new discarded Results (let _ = / .ok();). Violations:\n{}",
        violations.join("\n")
    );
}

#[test]
fn counterexample_discard_ratchet_flags_new_and_raised_counts_and_allows_reductions() {
    let baseline: &[(&str, usize, usize)] = &[("crates/x/src/a.rs", 2, 1)];
    // Unchanged, lowered, or fully cleaned files pass.
    assert!(
        discard_regressions_for_crate("x", &[("crates/x/src/a.rs".to_string(), 2, 1)], baseline)
            .is_empty()
    );
    assert!(
        discard_regressions_for_crate("x", &[("crates/x/src/a.rs".to_string(), 0, 0)], baseline)
            .is_empty()
    );
    // Raising either counter fails.
    assert!(
        !discard_regressions_for_crate("x", &[("crates/x/src/a.rs".to_string(), 3, 1)], baseline)
            .is_empty()
    );
    assert!(
        !discard_regressions_for_crate("x", &[("crates/x/src/a.rs".to_string(), 2, 2)], baseline)
            .is_empty()
    );
    // A brand new file with any discard fails.
    let new_file = vec![("crates/x/src/b.rs".to_string(), 1, 0)];
    let violations = discard_regressions_for_crate("x", &new_file, baseline);
    assert_eq!(violations.len(), 1);
    assert!(violations[0].contains("introduces discarded results"));
    // Detector counts the two discard shapes and ignores test-only items.
    let sample = "fn f() { let _ = g(); h().ok(); let _ = std::fs::remove_file(p); }\n#[cfg(test)]\nmod tests { fn t() { let _ = 1; } }";
    let prod = strip_production_code(sample);
    assert_eq!(count_discarded_results(&prod), (2, 1));
}

// ---------------------------------------------------------------------------
// A4: production file size ratchet (>=1300-line files may only shrink)
// ---------------------------------------------------------------------------

/// Registered line counts for production files at or above 1300 lines. Each entry may only
/// shrink as files are split by responsibility; the hard 1500-line axiom remains in hygiene.rs.
const FILE_SIZE_RATCHET_BASELINE: &[(&str, usize)] = &[];

/// Returns size-ratchet violations for a list of `(relative path, line count)` production files.
pub(crate) fn file_size_ratchet_violations(
    files: &[(String, usize)],
    baseline: &[(&str, usize)],
) -> Vec<String> {
    let mut violations = Vec::new();
    for (rel, lines) in files {
        if *lines >= 1300 {
            match baseline.iter().find(|(b_rel, _)| b_rel == rel) {
                Some((_, cap)) => {
                    if lines > cap {
                        violations.push(format!("{rel} grew to {lines} lines (ratchet cap {cap})"));
                    }
                }
                None => violations.push(format!("{rel} is a new file at {lines} lines (>= 1300 ceiling); split it by responsibility")),
            }
        }
    }
    violations
}

#[test]
fn production_file_size_ratchet_blocks_growth_of_large_files() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    let mut prod = Vec::new();
    for file in files {
        let rel = file
            .strip_prefix(&root)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        if !rel.starts_with("crates/") || rel.starts_with("crates/cbx-domain/tests/") {
            continue;
        }
        if rel.contains("/tests/")
            || rel.ends_with("_tests.rs")
            || rel.ends_with("tests.rs")
            || rel.ends_with("test_hooks.rs")
        {
            continue;
        }
        let lines = fs::read_to_string(&file)
            .unwrap_or_default()
            .lines()
            .count();
        prod.push((rel, lines));
    }
    let violations = file_size_ratchet_violations(&prod, FILE_SIZE_RATCHET_BASELINE);
    assert!(
        violations.is_empty(),
        "production file size ratchet violated (large files may only shrink):\n{}",
        violations.join("\n")
    );
}

#[test]
fn counterexample_file_size_ratchet_flags_growth_and_new_large_files_only() {
    let baseline: &[(&str, usize)] = &[("crates/a/src/big.rs", 1400)];
    let ok = vec![
        ("crates/a/src/big.rs".to_string(), 1400),
        ("crates/a/src/small.rs".to_string(), 1299),
    ];
    assert!(file_size_ratchet_violations(&ok, baseline).is_empty());
    let shrunk = vec![("crates/a/src/big.rs".to_string(), 1200)];
    assert!(file_size_ratchet_violations(&shrunk, baseline).is_empty());
    let grown = vec![("crates/a/src/big.rs".to_string(), 1401)];
    let v = file_size_ratchet_violations(&grown, baseline);
    assert_eq!(v.len(), 1);
    assert!(v[0].contains("grew to 1401"));
    let new_large = vec![("crates/a/src/new_big.rs".to_string(), 1300)];
    let v = file_size_ratchet_violations(&new_large, baseline);
    assert_eq!(v.len(), 1);
    assert!(v[0].contains("new file at 1300 lines"));
}

// ---------------------------------------------------------------------------
// A5: host-coupling ratchet (UI layers must not add Rc<AppRuntime>; AppRuntime fields frozen)
// ---------------------------------------------------------------------------

/// UI-layer directories whose production code must not add new `Rc<AppRuntime>` occurrences.
const UI_HOST_COUPLING_DIRS: &[&str] = &[
    "crates/cbx-ui-history/src",
    "crates/cbx-ui-shell/src",
    "crates/cbx-ui-settings/src",
    "crates/cbx-ui-vault/src",
];

/// Counts `Rc<AppRuntime>` occurrences in stripped production code.
pub(crate) fn count_rc_app_runtime(stripped_prod: &str) -> usize {
    stripped_prod.matches("Rc<AppRuntime>").count()
}

/// Collects `(relative path, Rc<AppRuntime> count)` for production files under the UI dirs.
fn ui_host_coupling_counts(root: &std::path::Path) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    for dir in UI_HOST_COUPLING_DIRS {
        let mut files = Vec::new();
        collect_rs_files(&root.join(dir), &mut files);
        for file in files {
            let rel = file
                .strip_prefix(root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.ends_with("_tests.rs") || rel.ends_with("tests.rs") || rel.contains("/tests/") {
                continue;
            }
            let raw = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&raw);
            let stripped = crate::strip_rust_comments_and_strings(&prod);
            let count = count_rc_app_runtime(&stripped);
            if count > 0 {
                out.push((rel, count));
            }
        }
    }
    out.sort();
    out
}

#[test]
#[ignore = "maintenance helper: prints UI-layer Rc<AppRuntime> baseline and AppRuntime field count"]
fn print_ui_host_coupling_baseline() {
    let root = workspace_root();
    for (rel, count) in ui_host_coupling_counts(&root) {
        println!("    (\"{rel}\", {count}),");
    }
    println!("AppRuntime fields: {}", app_runtime_field_count(&root));
}

/// Counts struct fields of `AppRuntime` in `runtime/mod.rs` (lines with `name: Type,` between the
/// struct opening and its closing brace).
fn app_runtime_field_count(root: &std::path::Path) -> usize {
    let raw =
        fs::read_to_string(root.join("crates/cbx-host/src/runtime/mod.rs")).unwrap_or_default();
    let mut in_struct = false;
    let mut depth = 0i32;
    let mut fields = 0usize;
    for line in raw.lines() {
        if !in_struct {
            if line.trim_start().starts_with("pub struct AppRuntime {") {
                in_struct = true;
                depth = 1;
            }
            continue;
        }
        depth += line.matches('{').count() as i32 - line.matches('}').count() as i32;
        if depth <= 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.ends_with(',')
            && trimmed.contains(':')
            && !trimmed.starts_with("//")
            && !trimmed.starts_with('#')
        {
            fields += 1;
        }
    }
    fields
}

/// Registered `Rc<AppRuntime>` occurrences per UI-layer production file; restricted strictly to
/// composition-root startup and smoke-test entrypoints.
const UI_HOST_COUPLING_BASELINE: &[(&str, usize)] = &[
    ("crates/cbx-ui-shell/src/smoke.rs", 1),
    ("crates/cbx-ui-shell/src/startup.rs", 2),
];

/// Composition-root files permitted to bind concrete `AppRuntime` and project full `Host` handles
/// into narrow capabilities during process launch.
const COMPOSITION_ROOT_ONLY_FILES: &[&str] = &[
    "crates/cbx-ui-shell/src/startup.rs",
    "crates/cbx-ui-shell/src/smoke.rs",
];

/// Audits a single comment/string/test-stripped production UI file for concrete host coupling:
/// internal `trigger_sm` locks, concrete `AppRuntime` references, or full `Host` / `HostPorts`
/// handles outside the registered composition-root entrypoints.
pub(crate) fn ui_decoupling_violations_for_file(rel: &str, stripped_prod: &str) -> Vec<String> {
    let mut violations = Vec::new();
    if stripped_prod.contains("trigger_sm") {
        violations.push(format!(
            "{rel} accesses internal `trigger_sm` lock directly; route through `ShellControlPort`"
        ));
    }
    if COMPOSITION_ROOT_ONLY_FILES.contains(&rel) {
        return violations;
    }
    if stripped_prod.contains("AppRuntime") {
        violations.push(format!(
            "{rel} references concrete `AppRuntime` outside composition-root startup; depend on narrow ports"
        ));
    }
    if stripped_prod.contains("HostPorts")
        || stripped_prod.contains("cbx_client::Host")
        || stripped_prod.contains("use cbx_client::Host")
        || stripped_prod.contains("host: Host")
        || stripped_prod.contains("host: cbx_client::Host")
    {
        violations.push(format!(
            "{rel} retains full `Host` or `HostPorts` handle outside composition-root startup; depend on narrow capability ports"
        ));
    }
    violations
}

/// Checks whether a parsed view/core crate manifest introduces a forbidden reverse edge to
/// concrete host/engine/storage crates.
pub(crate) fn forbidden_ui_reverse_dep_violations(
    crate_name: &str,
    unconditional_deps: &std::collections::BTreeSet<String>,
) -> Vec<String> {
    const FORBIDDEN_REVERSE_DEPS: &[&str] = &[
        "cbx-host",
        "cbx-engine",
        "cbx-storage",
        "cbx-sync",
        "cbx-ocr",
        "cbx-updater",
    ];
    let mut violations = Vec::new();
    for dep in FORBIDDEN_REVERSE_DEPS {
        if unconditional_deps.contains(*dep) {
            violations.push(format!(
                "UI crate `{crate_name}` introduces forbidden production reverse dependency `{dep}`"
            ));
        }
    }
    violations
}

/// Registered `AppRuntime` struct field count; must never grow.
const APP_RUNTIME_FIELD_CAP: usize = 40;

/// Returns violations for UI-layer `Rc<AppRuntime>` counts against the registered baseline.
pub(crate) fn host_coupling_violations(
    files: &[(String, usize)],
    baseline: &[(&str, usize)],
) -> Vec<String> {
    let mut violations = Vec::new();
    for (rel, count) in files {
        if *count == 0 {
            continue;
        }
        match baseline.iter().find(|(b_rel, _)| b_rel == rel) {
            Some((_, cap)) => {
                if count > cap {
                    violations.push(format!("{rel} increased Rc<AppRuntime> occurrences to {count} (baseline {cap})"));
                }
            }
            None => violations.push(format!("{rel} introduces Rc<AppRuntime> in a UI file with no registered baseline ({count} occurrences); depend on a narrow capability port instead")),
        }
    }
    violations
}

#[test]
fn ui_layers_forbid_new_rc_app_runtime_and_app_runtime_field_growth() {
    let root = workspace_root();
    let files = ui_host_coupling_counts(&root);
    let violations = host_coupling_violations(&files, UI_HOST_COUPLING_BASELINE);
    assert!(
        violations.is_empty(),
        "host coupling ratchet violated:\n{}",
        violations.join("\n")
    );
    let fields = app_runtime_field_count(&root);
    assert!(
        fields > 0 && fields <= APP_RUNTIME_FIELD_CAP,
        "AppRuntime field count must stay within the registered cap {APP_RUNTIME_FIELD_CAP}, found {fields}"
    );
}

#[test]
fn ui_controllers_and_views_forbid_concrete_runtime_full_host_and_internal_locks() {
    let root = workspace_root();
    let mut violations = Vec::new();
    let mut ui_dirs = vec!["crates/cbx-ui-core/src"];
    ui_dirs.extend_from_slice(UI_HOST_COUPLING_DIRS);

    for dir in ui_dirs {
        let mut files = Vec::new();
        collect_rs_files(&root.join(dir), &mut files);
        for file in files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.ends_with("_tests.rs")
                || rel.ends_with("tests.rs")
                || rel.ends_with("test_hooks.rs")
                || rel.contains("/tests/")
            {
                continue;
            }
            let raw = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&raw);
            let stripped = crate::strip_rust_comments_and_strings(&prod);
            violations.extend(ui_decoupling_violations_for_file(&rel, &stripped));
        }
    }

    for krate in [
        "cbx-ui-core",
        "cbx-ui-vault",
        "cbx-ui-history",
        "cbx-ui-settings",
    ] {
        let raw = fs::read_to_string(root.join("crates").join(krate).join("Cargo.toml"))
            .unwrap_or_default();
        let parsed = crate::parse_crate_manifest_str(&raw);
        violations.extend(forbidden_ui_reverse_dep_violations(
            krate,
            &parsed.unconditional_deps,
        ));
    }

    assert!(
        violations.is_empty(),
        "UI controller/view decoupling invariants violated:\n{}",
        violations.join("\n")
    );
}

#[test]
fn counterexample_ui_decoupling_guardrails_reject_concrete_runtime_full_host_and_reverse_dep() {
    // 1. Concrete runtime or internal lock re-introduced into ShellController is rejected.
    let runtime_reintroduced = strip_production_code(
        "pub struct ShellController { runtime: Rc<AppRuntime> }\nfn f(&self) { let _ = self.runtime.trigger_sm.lock(); }",
    );
    let v_runtime = ui_decoupling_violations_for_file(
        "crates/cbx-ui-shell/src/lib.rs",
        &crate::strip_rust_comments_and_strings(&runtime_reintroduced),
    );
    assert!(
        v_runtime.iter().any(|m| m.contains("AppRuntime")),
        "expected concrete AppRuntime violation, got {v_runtime:?}"
    );
    assert!(
        v_runtime.iter().any(|m| m.contains("trigger_sm")),
        "expected internal trigger_sm lock violation, got {v_runtime:?}"
    );

    // 2. Full Host handle re-introduced into a view crate is rejected.
    let full_host_reintroduced =
        strip_production_code("use cbx_client::Host;\npub struct HistoryPanel { host: Host }");
    let v_host = ui_decoupling_violations_for_file(
        "crates/cbx-ui-history/src/lib.rs",
        &crate::strip_rust_comments_and_strings(&full_host_reintroduced),
    );
    assert!(
        v_host.iter().any(|m| m.contains("full `Host`")),
        "expected full Host violation, got {v_host:?}"
    );

    // 3. Reverse dependency from UI core/view crate onto cbx-host is rejected.
    let reverse_manifest =
        "[package]\nname = \"cbx-ui-core\"\n[dependencies]\ncbx-host.workspace = true\n";
    let parsed = crate::parse_crate_manifest_str(reverse_manifest);
    let v_rev = forbidden_ui_reverse_dep_violations("cbx-ui-core", &parsed.unconditional_deps);
    assert!(
        v_rev.iter().any(|m| m.contains("cbx-host")),
        "expected reverse dependency violation, got {v_rev:?}"
    );
}

#[test]
fn counterexample_host_coupling_ratchet_flags_new_and_raised_and_allows_reductions() {
    let baseline: &[(&str, usize)] = &[("crates/cbx-ui-shell/src/lib.rs", 3)];
    assert!(
        host_coupling_violations(
            &[("crates/cbx-ui-shell/src/lib.rs".to_string(), 3)],
            baseline
        )
        .is_empty()
    );
    assert!(
        host_coupling_violations(
            &[("crates/cbx-ui-shell/src/lib.rs".to_string(), 0)],
            baseline
        )
        .is_empty()
    );
    let raised = host_coupling_violations(
        &[("crates/cbx-ui-shell/src/lib.rs".to_string(), 4)],
        baseline,
    );
    assert_eq!(raised.len(), 1);
    assert!(raised[0].contains("increased Rc<AppRuntime>"));
    let new_file = host_coupling_violations(
        &[("crates/cbx-ui-history/src/new_panel.rs".to_string(), 1)],
        baseline,
    );
    assert_eq!(new_file.len(), 1);
    assert!(new_file[0].contains("introduces Rc<AppRuntime>"));
    // Detector counts only production occurrences and ignores comments/strings/test items.
    let sample = "struct A { runtime: Rc<AppRuntime>, other: Rc<AppRuntime> }\n// Rc<AppRuntime> in comment\nconst S: &str = \"Rc<AppRuntime>\";\n#[cfg(test)]\nmod t { fn x(_: Rc<AppRuntime>) {} }";
    let prod = strip_production_code(sample);
    assert_eq!(
        count_rc_app_runtime(&crate::strip_rust_comments_and_strings(&prod)),
        2
    );
}
