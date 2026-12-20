//! Code hygiene, high-cohesion file line budget, governance/brand assets, bilingual locale
//! symmetry, and lexical comment/string stripping self-checks.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;

use crate::{
    MAX_SOURCE_FILE_LINES, collect_rs_files, extract_balanced_fn_body, is_axioms_test_file,
    parse_crate_manifest_str, strip_production_code, strip_rust_comments_and_strings,
    strip_rust_comments_for_scan, workspace_root,
};

#[test]
fn zero_clippy_allows_zero_const_chunks_exact_and_high_cohesion_line_budget() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    let forbidden_allow = concat!("#[allow(", "clippy::");
    let forbidden_inner_allow = concat!("#![allow(", "clippy::");

    for file in files {
        let content = fs::read_to_string(&file).unwrap_or_default();
        let line_count = content.lines().count();
        assert!(
            line_count <= MAX_SOURCE_FILE_LINES,
            "file {:?} has {line_count} lines (exceeds high-cohesion ceiling of {MAX_SOURCE_FILE_LINES} lines)",
            file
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
    for required in [
        "AGENTS.md",
        "CLAUDE.md",
        "LESSONS.md",
        "docs/code-standards.md",
        "docs/contributors.md",
        "docs/subsystems/README.md",
        "docs/subsystems/platform-isolation.md",
        "assets/brand/app_icon.svg",
        "assets/brand/app_icon_256.png",
        "assets/brand/app_icon_1024.png",
        "assets/brand/app_icon_macos_1024.png",
        "assets/brand/clipboardx.ico",
        "assets/brand/tray_icon_64.png",
        "assets/brand/tray_icon_macos_template.svg",
        "assets/brand/tray_icon_macos_template_44.png",
    ] {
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

    assert!(
        !root.join("docs/superpowers").exists(),
        "process draft directory docs/superpowers is strictly forbidden"
    );
    assert!(
        !root.join("docs/arch-v2").exists(),
        "internal planning directory docs/arch-v2 must not be committed"
    );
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
cbx-model.workspace = true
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
        "cbx-model",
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

    for file in files {
        let content = fs::read_to_string(&file).unwrap_or_default();
        let prod = strip_production_code(&content);
        let stripped = strip_rust_comments_and_strings(&prod);

        assert!(
            !stripped.contains("let _ = thread::Builder::new()")
                && !stripped.contains("let _ = std::thread::Builder::new()")
                && !stripped.contains("let _ = thread::spawn(")
                && !stripped.contains("let _ = std::thread::spawn("),
            "production code in {:?} must handle OS thread spawn failures explicitly instead of discarding them with `let _ =`",
            file
        );

        // Also forbid chaining `.spawn(...).ok()` in production code.
        let lines: Vec<&str> = stripped.lines().collect();
        for (idx, line) in lines.iter().enumerate() {
            let trimmed = line.trim();
            if trimmed == ".ok();" {
                let start = idx.saturating_sub(40);
                let window = lines[start..=idx].join("\n");
                if window.contains("Builder::new()") || window.contains(".spawn(") {
                    assert!(
                        !window.contains("thread::Builder::new()"),
                        "production code in {:?}:{} must not discard thread::Builder::spawn errors via `.ok()`",
                        file,
                        idx + 1
                    );
                }
            }
        }
    }
}

#[test]
fn ui_modules_forbid_discarding_critical_write_results() {
    let root = workspace_root();
    let ui_dirs = [
        "crates/cbx-app/src/history",
        "crates/cbx-app/src/settings",
        "crates/cbx-app/src/vault",
        "crates/cbx-app/src/shell",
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
            let content = fs::read_to_string(&file).unwrap_or_default();
            let prod = strip_production_code(&content);
            let stripped = strip_rust_comments_and_strings(&prod);
            let lines: Vec<&str> = stripped.lines().collect();
            for (idx, line) in lines.iter().enumerate() {
                let Some(pos) = line.find("let _ =") else {
                    continue;
                };
                // Collect only up to the terminating `;` of this `let _ =` statement so sibling
                // statements on following lines never trigger false positives.
                let mut stmt = String::new();
                for (offset, l) in lines[idx..].iter().take(6).enumerate() {
                    let slice = if offset == 0 { &l[pos..] } else { l };
                    if let Some(semi) = slice.find(';') {
                        stmt.push_str(&slice[..=semi]);
                        break;
                    }
                    stmt.push_str(slice);
                    stmt.push(' ');
                }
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
