//! Code hygiene, the file line-budget ratchet, governance/brand assets, bilingual locale
//! symmetry, and lexical comment/string stripping self-checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use crate::{
    LINE_BUDGET_EXCEPTIONS, MAX_SOURCE_FILE_LINES, collect_rs_files, extract_balanced_fn_body,
    is_axioms_test_file, parse_crate_manifest_str, strip_production_code,
    strip_rust_comments_and_strings, strip_rust_comments_for_scan, workspace_root,
};

#[test]
fn zero_clippy_allows_zero_const_chunks_exact_and_line_budget_ratchet() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    let forbidden_allow = concat!("#[allow(", "clippy::");
    let forbidden_inner_allow = concat!("#![allow(", "clippy::");

    for (rel, ceiling) in LINE_BUDGET_EXCEPTIONS {
        let lines = fs::read_to_string(root.join(rel))
            .map(|content| content.lines().count())
            .unwrap_or(0);
        assert!(
            lines > MAX_SOURCE_FILE_LINES,
            "stale line-budget exception `{rel}` ({lines} lines, ceiling {ceiling}): remove it once the file is within {MAX_SOURCE_FILE_LINES} lines"
        );
    }

    for file in files {
        let content = fs::read_to_string(&file).unwrap_or_default();
        let line_count = content.lines().count();
        let rel = file
            .strip_prefix(&root)
            .map(|path| path.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let ceiling = LINE_BUDGET_EXCEPTIONS
            .iter()
            .find(|(path, _)| *path == rel)
            .map_or(MAX_SOURCE_FILE_LINES, |(_, ceiling)| *ceiling);
        assert!(
            line_count <= ceiling,
            "file {rel} has {line_count} lines (line-budget ratchet ceiling {ceiling}); split it or register a justified ceiling in LINE_BUDGET_EXCEPTIONS"
        );

        if is_axioms_test_file(&file) {
            continue;
        }

        let stripped = strip_rust_comments_and_strings(&content);
        assert!(
            !stripped.contains(forbidden_allow) && !stripped.contains(forbidden_inner_allow),
            "forbidden clippy allow attribute found in {:?}",
            file
        );

        for (idx, code) in stripped.lines().enumerate() {
            if let Some(pos) = code.find(".chunks_exact(") {
                let after = &code[pos + ".chunks_exact(".len()..];
                if let Some(arg) = after.split(')').next() {
                    let trimmed = arg.trim();
                    assert!(
                        trimmed.is_empty() || !trimmed.chars().all(|c| c.is_ascii_digit()),
                        "use `as_chunks::<N>()` instead of constant `.chunks_exact({trimmed})` in {:?}:{}",
                        file,
                        idx + 1
                    );
                }
            }
        }
    }
}

#[test]
fn governance_files_brand_assets_and_forbidden_dirs_check() {
    let root = workspace_root();
    let required_docs = [
        "AGENTS.md",
        "CLAUDE.md",
        "LESSONS.md",
        "docs/subsystems/platform-isolation.md",
        "docs/subsystems/data-and-runtime.md",
        "docs/subsystems/engineering-workflow.md",
    ];
    for required in required_docs.into_iter().chain([
        "assets/brand/app_icon.svg",
        "assets/brand/app_icon_256.png",
        "assets/brand/app_icon_1024.png",
        "assets/brand/app_icon_macos_1024.png",
        "assets/brand/clipboardx.ico",
        "assets/brand/tray_icon_64.png",
        "assets/brand/tray_icon_macos_template.svg",
        "assets/brand/tray_icon_macos_template_44.png",
    ]) {
        assert!(
            root.join(required).is_file(),
            "required governance or brand file missing: {required}"
        );
    }

    let release_workflow =
        fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap_or_default();
    assert!(
        release_workflow.contains("BASE_PNG=\"assets/brand/app_icon_macos_1024.png\""),
        "macOS release packaging must generate AppIcon.icns from assets/brand/app_icon_macos_1024.png"
    );

    for forbidden_dir in [
        "docs/superpowers",
        "docs/arch-v2",
        "docs/architecture",
        ".trae",
    ] {
        assert!(
            !root.join(forbidden_dir).exists(),
            "process or redundant directory `{forbidden_dir}` must not exist in the repository"
        );
    }
}

fn parse_flat_yaml_locale(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let mut stack: Vec<(usize, String)> = Vec::new();

    for raw_line in raw.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = trimmed_end.len() - trimmed.len();
        let Some((key_part, val_part)) = trimmed.split_once(':') else {
            continue;
        };
        let key = key_part.trim();
        let val = val_part.trim();

        while stack
            .last()
            .is_some_and(|(prev_indent, _)| *prev_indent >= indent)
        {
            stack.pop();
        }

        if val.is_empty() {
            stack.push((indent, key.to_owned()));
        } else {
            let mut full_key = String::new();
            for (_, seg) in &stack {
                full_key.push_str(seg);
                full_key.push('.');
            }
            full_key.push_str(key);
            let unquoted = val
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(val)
                .to_owned();
            map.insert(full_key, unquoted);
        }
    }
    map
}

fn extract_placeholders(value: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut rest = value;
    while let Some(start) = rest.find("%{") {
        let after = &rest[start + 2..];
        if let Some(end) = after.find('}') {
            out.insert(after[..end].to_owned());
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}

fn extract_t_macro_keys_from_code(stripped_code: &str) -> Vec<String> {
    let bytes = stripped_code.as_bytes();
    let needle = b"t!(\"";
    let mut keys = Vec::new();
    let mut i = 0;
    while i + needle.len() < bytes.len() {
        if &bytes[i..i + needle.len()] == needle {
            let valid_boundary = i == 0 || {
                let prev = bytes[i - 1];
                !(prev.is_ascii_alphanumeric() || prev == b'_')
            };
            if valid_boundary {
                let start = i + needle.len();
                let mut end = start;
                while end < bytes.len() && bytes[end] != b'"' {
                    end += 1;
                }
                if end < bytes.len()
                    && end > start
                    && let Ok(k) = std::str::from_utf8(&bytes[start..end])
                    && k.contains('.')
                {
                    keys.push(k.to_owned());
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    keys
}

#[test]
fn bilingual_locale_files_maintain_strict_key_and_placeholder_symmetry() {
    let root = workspace_root();
    let zh_raw = fs::read_to_string(root.join("locales/zh-CN.yml")).unwrap_or_default();
    let en_raw = fs::read_to_string(root.join("locales/en-US.yml")).unwrap_or_default();

    let zh = parse_flat_yaml_locale(&zh_raw);
    let en = parse_flat_yaml_locale(&en_raw);
    assert!(
        zh.len() >= 200,
        "expected comprehensive locale catalog (>= 200 keys), found {}",
        zh.len()
    );

    let zh_keys: BTreeSet<&String> = zh.keys().collect();
    let en_keys: BTreeSet<&String> = en.keys().collect();

    let only_zh: Vec<&&String> = zh_keys.difference(&en_keys).collect();
    let only_en: Vec<&&String> = en_keys.difference(&zh_keys).collect();
    assert!(
        only_zh.is_empty() && only_en.is_empty(),
        "locale key asymmetry: only_in_zh={only_zh:?}, only_in_en={only_en:?}"
    );

    for (key, zh_val) in &zh {
        if let Some(en_val) = en.get(key) {
            let zh_ph = extract_placeholders(zh_val);
            let en_ph = extract_placeholders(en_val);
            assert_eq!(
                zh_ph, en_ph,
                "interpolation placeholder mismatch for locale key `{key}`"
            );
        }
    }

    let synthetic = "let a = concat!(\"foo.bar\", \"x\"); let b = crate::t!(\"settings.general.__broken_probe__\");";
    let synthetic_hits = extract_t_macro_keys_from_code(synthetic);
    assert_eq!(
        synthetic_hits,
        vec!["settings.general.__broken_probe__".to_owned()]
    );

    let mut rs_files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut rs_files);
    let mut missing_in_catalog: Vec<(String, String)> = Vec::new();
    let mut all_source_corpus = String::new();
    for file in rs_files {
        if is_axioms_test_file(&file) {
            continue;
        }
        let stripped = strip_rust_comments_for_scan(&fs::read_to_string(&file).unwrap_or_default());
        all_source_corpus.push('\n');
        all_source_corpus.push_str(&stripped);
        for key in extract_t_macro_keys_from_code(&stripped) {
            if !zh.contains_key(&key) || !en.contains_key(&key) {
                let rel = file
                    .strip_prefix(&root)
                    .unwrap_or(&file)
                    .to_string_lossy()
                    .into_owned();
                missing_in_catalog.push((key, rel));
            }
        }
    }
    assert!(
        missing_in_catalog.is_empty(),
        "unregistered `t!(...)` locale keys referenced in Rust sources: {missing_in_catalog:?}"
    );

    let orphan_keys: Vec<&String> = zh
        .keys()
        .filter(|key| !all_source_corpus.contains(&format!("\"{key}\"")))
        .collect();
    assert!(
        orphan_keys.is_empty(),
        "unreferenced orphan locale keys found in locales/*.yml: {orphan_keys:?}"
    );
}

#[test]
fn counterexample_lexical_scanner_handles_nested_block_comments_urls_and_raw_strings() {
    // URL `https://` inside a string literal must NOT truncate the remainder of the line,
    // while nested block comments and raw strings containing fake tokens must be neutralized.
    let sample = concat!(
        "let url = \"https://example.com\"; let real = target_os_call();\n",
        "/* outer /* inner */ still comment #[allow(clippy::all)] */\n",
        "let raw_doc = r#\"#[cfg(target_os = \"linux\")] // not code\"#; let ok = 1;\n",
        "// trailing comment .chunks_exact(4)\n",
    );
    let masked = strip_rust_comments_and_strings(sample);
    assert!(masked.contains("target_os_call()"));
    assert!(masked.contains("let ok = 1;"));
    assert!(!masked.contains("clippy::all"));
    assert!(!masked.contains("target_os ="));
    assert!(!masked.contains("chunks_exact"));
    assert_eq!(masked.lines().count(), sample.lines().count());

    // Preserving strings keeps `t!("...")` keys intact even when a line also contains `https://`.
    let locale_sample =
        "let u = \"https://a.b\"; let k = t!(\"toast.moved_to_favorites\"); // t!(\"fake.key\")";
    let kept = strip_rust_comments_for_scan(locale_sample);
    assert_eq!(
        extract_t_macro_keys_from_code(&kept),
        vec!["toast.moved_to_favorites".to_owned()]
    );
}

#[test]
fn counterexample_scope_aware_strip_production_code_scans_past_inline_cfg_test_items() {
    let sample = concat!(
        "#[cfg(test)]\n",
        "use crate::fake_only::{Alpha, Beta};\n",
        "\n",
        "#[cfg(all(unix, test))]\n",
        "fn test_helper() -> u32 {\n",
        "    let x = OsKind::Windows;\n",
        "    x as u32\n",
        "}\n",
        "\n",
        "#[cfg(any(target_os = \"linux\", test))]\n",
        "pub fn shared_linux_prod_fn() {\n",
        "    let must_survive = trailing_prod_call();\n",
        "}\n",
        "\n",
        "#[cfg(test)]\n",
        "mod tests {\n",
        "    fn inside_test_mod() { OsKind::MacOs; }\n",
        "}\n",
        "\n",
        "pub fn prod_after_test_mod() {\n",
        "    /* UTF-8 中文注释不会造成切片越界 */\n",
        "    post_test_mod_violation_probe();\n",
        "}\n",
    );

    let stripped = strip_production_code(sample);
    assert_eq!(stripped.lines().count(), sample.lines().count());
    assert!(!stripped.contains("fake_only"));
    assert!(!stripped.contains("OsKind::Windows"));
    assert!(!stripped.contains("OsKind::MacOs"));
    assert!(
        stripped.contains("trailing_prod_call()"),
        "`cfg(any(..., test))` is compiled in production and must NOT be stripped"
    );
    assert!(
        stripped.contains("post_test_mod_violation_probe()"),
        "production items appearing AFTER `#[cfg(test)]` must remain visible to axioms"
    );

    let body = extract_balanced_fn_body(&stripped, "pub fn prod_after_test_mod(");
    assert!(body.is_some_and(|b| b.contains("post_test_mod_violation_probe()")));
}

#[test]
fn counterexample_manifest_parser_detects_subtable_dependencies_and_package_aliases() {
    let manifest_toml = r#"
[package]
name = "cbx-sample"

[lints]
workspace = true

[dependencies]
cbx-domain.workspace = true
stealth_alias = { version = "0.1", package = "rusqlite" }

[dependencies.subtable_dep]
version = "1.0"
package = "enigo"

[build-dependencies]
cc = "1.0"

[target.'cfg(target_os = "linux")'.dependencies.linux_sub]
version = "0.2"
package = "libappindicator"
"#;

    let parsed = parse_crate_manifest_str(manifest_toml);
    assert_eq!(parsed.name, "cbx-sample");
    assert!(parsed.inherits_workspace_lints);
    for expected_uncond in [
        "cbx-domain",
        "stealth_alias",
        "rusqlite",
        "subtable_dep",
        "enigo",
        "cc",
    ] {
        assert!(
            parsed.unconditional_deps.contains(expected_uncond),
            "missing unconditional dep `{expected_uncond}` in {:?}",
            parsed.unconditional_deps
        );
    }
    assert!(parsed.all_deps.contains("linux_sub"));
    assert!(parsed.all_deps.contains("libappindicator"));
    assert!(!parsed.unconditional_deps.contains("libappindicator"));
}

#[test]
fn cbx_app_forbids_discarded_thread_spawns() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates/cbx-app/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-ui-core/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-ui-vault/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-ui-history/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-ui-settings/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-ui-shell/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-runtime/src"), &mut files);
    collect_rs_files(&root.join("crates/cbx-daemon/src"), &mut files);

    for file in files {
        let content = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_production_code(&content);
        let stripped = strip_rust_comments_and_strings(&prod);
        // Whitespace inside the discarded spawn (line breaks, indentation) must not hide it.
        let compact: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();

        assert!(
            !compact.contains("let_=thread::Builder::new()")
                && !compact.contains("let_=std::thread::Builder::new()")
                && !compact.contains("let_=thread::spawn(")
                && !compact.contains("let_=std::thread::spawn("),
            "production code in {:?} must handle OS thread spawn failures explicitly instead of discarding them with `let _ =`",
            file
        );

        // Also forbid discarding a thread spawn error through `.ok()`. Statements are split on
        // depth-zero semicolons, so a `.ok();` that ends a chain on its own line, or a spawn
        // chain spread over many lines, is judged as one statement instead of being missed.
        // `.spawn(...)` is matched by its parentheses so only a spawn whose own result is
        // discarded through `.ok()` counts; an unrelated `.ok()` inside the worker closure does not.
        if spawn_result_discarded(&stripped) {
            let statement = split_top_level_statements(&stripped)
                .into_iter()
                .find(|statement| spawn_result_discarded(statement))
                .unwrap_or_default();
            {
                panic!(
                    "production code in {:?} must not discard thread::Builder::spawn errors via `.ok()`: {statement}",
                    file
                );
            }
        }
    }
}

/// Returns `true` when a `.spawn(...)` call is immediately followed by `.ok()`, ignoring
/// whitespace and line breaks between the call and the discarded result.
fn spawn_result_discarded(code: &str) -> bool {
    let compact: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    let mut rest = compact.as_str();
    while let Some(pos) = rest.find(".spawn(") {
        let after_open = pos + ".spawn(".len();
        let mut depth: i32 = 1;
        for (offset, ch) in rest[after_open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        if rest[after_open + offset + 1..].starts_with(".ok()") {
                            return true;
                        }
                        break;
                    }
                }
                _ => {}
            }
        }
        rest = &rest[after_open..];
    }
    false
}

/// Splits `code` into statements at every semicolon that sits outside parentheses, brackets,
/// and braces, so a `;` inside a closure body or an argument list never ends a statement early.
fn split_top_level_statements(code: &str) -> Vec<String> {
    let mut statements = Vec::new();
    let mut current = String::new();
    let mut depth: i32 = 0;
    for ch in code.chars() {
        match ch {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            ';' if depth <= 0 => {
                current.push(ch);
                statements.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(ch);
    }
    if !current.trim().is_empty() {
        statements.push(current);
    }
    statements
}

/// Returns the full `let _ = ...;` statement starting at `pos` on line `idx`, however many
/// lines it spans. It ends at the first semicolon outside parentheses, brackets, and braces.
fn discarded_statement(lines: &[&str], idx: usize, pos: usize) -> String {
    let mut stmt = String::new();
    let mut depth: i32 = 0;
    for (offset, line) in lines[idx..].iter().enumerate() {
        let slice = if offset == 0 { &line[pos..] } else { line };
        for ch in slice.chars() {
            match ch {
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth -= 1,
                ';' if depth <= 0 => {
                    stmt.push(ch);
                    return stmt;
                }
                _ => {}
            }
            stmt.push(ch);
        }
        stmt.push(' ');
    }
    stmt
}

/// Finds `let _ =` on a line, tolerating any whitespace between the tokens. Returns the byte
/// offset of the `let` keyword.
fn find_discarded_let(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut start = 0;
    while let Some(pos) = line[start..].find("let") {
        let at = start + pos;
        let is_word_start = at == 0 || {
            let prev = bytes[at - 1];
            !(prev.is_ascii_alphanumeric() || prev == b'_')
        };
        if is_word_start {
            let mut rest = &line[at + "let".len()..];
            rest = rest.trim_start();
            if let Some(after_underscore) = rest.strip_prefix('_')
                && after_underscore
                    .chars()
                    .next()
                    .is_none_or(char::is_whitespace)
                && after_underscore.trim_start().starts_with('=')
            {
                return Some(at);
            }
        }
        start = at + "let".len();
    }
    None
}

#[test]
fn ui_modules_forbid_discarding_critical_write_results() {
    let root = workspace_root();
    let ui_dirs = [
        "crates/cbx-ui-history/src",
        "crates/cbx-ui-settings/src",
        "crates/cbx-ui-vault/src",
        "crates/cbx-ui-shell/src",
    ];
    let forbidden_ops = [
        "execute_paste(",
        "execute_paste_with_mode(",
        "execute_raw_text_paste(",
        "execute_raw_text_copy_only(",
        "write_clipboard_with_copy_cue(",
        "write_vault_secret_to_clipboard(",
        "write_clipboard_payload_checked(",
        "assign_group(",
        "add_item_tag(",
        "add_item_tags(",
        "delete_vault_entry(",
        "toggle_vault_auto_submit(",
        "reclaim_disk_space(",
        "pin_item(",
        "unpin_item(",
        "set_launch_at_startup(",
        "apply_staged_update_and_handoff(",
    ];

    for rel_dir in ui_dirs {
        let dir = root.join(rel_dir);
        if !dir.is_dir() {
            continue;
        }
        let mut files = Vec::new();
        collect_rs_files(&dir, &mut files);
        for file in files {
            let file_name = file
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&content);
            let stripped = strip_rust_comments_and_strings(&prod);
            let lines: Vec<&str> = stripped.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                let Some(pos) = find_discarded_let(line) else {
                    continue;
                };
                // The whole statement is inspected, however many lines it spans, so a discarded
                // critical write at the end of a long chained call can never slip through.
                let stmt = discarded_statement(&lines, idx, pos);
                for op in forbidden_ops {
                    assert!(
                        !stmt.contains(op),
                        "UI production code in {:?}:{} must handle `{op}` errors explicitly instead of discarding them with `let _ =`",
                        file,
                        idx + 1
                    );
                }
            }
        }
    }
}

#[test]
fn counterexample_discard_scanners_judge_whole_statements_not_fixed_line_windows() {
    // A `let _ =` chain whose critical write sits more than six lines past its start is still
    // reported: the old gate only read the first six lines and saw nothing forbidden.
    let long_chain: Vec<String> = std::iter::once("let _ = wrapper(".to_string())
        .chain((0..9).map(|i| format!("    step_{i}(),")))
        .chain([
            "    execute_paste(id, false, false),".to_string(),
            ");".to_string(),
        ])
        .collect();
    let lines: Vec<&str> = long_chain.iter().map(String::as_str).collect();
    let stmt = discarded_statement(&lines, 0, 0);
    assert!(
        stmt.contains("execute_paste("),
        "statement must span every line until `;`"
    );

    // A semicolon inside a closure body must not end the statement early.
    let closure = [
        "let _ = run(|| { inner();",
        "    write_clipboard_with_copy_cue(payload)",
        "});",
    ];
    let stmt = discarded_statement(&closure, 0, 0);
    assert!(stmt.contains("write_clipboard_with_copy_cue("));

    // `let _ =` is matched with irregular whitespace but never `let x =` or `let_mut`.
    assert_eq!(find_discarded_let("let _ = foo();"), Some(0));
    assert_eq!(find_discarded_let("    let  _\t=  foo();"), Some(4));
    assert_eq!(
        find_discarded_let("let x = foo(); let _ = bar();"),
        Some("let x = foo(); ".len())
    );
    assert_eq!(find_discarded_let("let mut x = 1;"), None);
    assert_eq!(find_discarded_let("letlet _ = 1;"), None);

    // A spawn chain ending in `.ok();` on its own line is flagged even though no single line
    // reads `.ok();` together with the spawn.
    let spawn_chain = strip_rust_comments_and_strings(
        "thread::Builder::new()\n    .name(\"w\")\n    .spawn(worker)\n    .ok();",
    );
    assert!(
        spawn_result_discarded(&spawn_chain),
        "multi-line `.spawn(..).ok()` chain must be reported"
    );
    assert!(
        spawn_result_discarded("builder.spawn(move || run()).ok();"),
        "same-line `.spawn(..).ok()` must be reported"
    );
    // An `.ok()` that merely appears inside the worker closure is not a discarded spawn result.
    let handled = strip_rust_comments_and_strings(
        "if let Err(err) = thread::Builder::new().spawn(move || {
            let ok = std::env::current_exe().ok().is_some_and(|p| p.exists());
            run(ok);
        }) { log(err) }",
    );
    assert!(
        !spawn_result_discarded(&handled),
        "a handled spawn with an unrelated `.ok()` inside the closure must not be reported"
    );
    assert!(!spawn_result_discarded("let v = parse().ok();"));
}
