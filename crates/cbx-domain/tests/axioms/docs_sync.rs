//! Cross-verification gates keeping documentation, changelogs, relative Markdown links,
//! `LESSONS.md` axiom citations, and declarative `CliSpec` options 100% synchronized with code.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use cbx_config::{find_cli_option_spec, public_cli_option_specs, render_cli_help};

use crate::{collect_rs_files, workspace_root};

fn collect_md_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for path in sorted {
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && matches!(
                    name,
                    "target"
                        | ".git"
                        | "node_modules"
                        | "website"
                        | "data"
                        | ".trae"
                        | ".cursor"
                        | ".claude"
                        | ".screenshots"
                )
            {
                continue;
            }
            collect_md_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("md") {
            out.push(path);
        }
    }
}

fn normalize_lf(raw: &str) -> String {
    raw.replace("\r\n", "\n")
}

#[test]
fn changelog_and_website_changelog_stay_identical() {
    let root = workspace_root();
    let root_changelog =
        normalize_lf(&fs::read_to_string(root.join("CHANGELOG.md")).unwrap_or_default());
    assert!(
        !root_changelog.trim().is_empty(),
        "root CHANGELOG.md must not be empty"
    );
    let web_changelog_path = root.join("website/src/data/CHANGELOG.md");
    if web_changelog_path.is_file() {
        let web_changelog =
            normalize_lf(&fs::read_to_string(&web_changelog_path).unwrap_or_default());
        assert_eq!(
            root_changelog, web_changelog,
            "`website/src/data/CHANGELOG.md` drifted from root `CHANGELOG.md`; keep both files synchronized"
        );
    }
}

fn extract_markdown_relative_links(md: &str) -> Vec<String> {
    let mut links = Vec::new();
    let mut in_fence = false;

    for line in md.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0usize;
        while i + 3 < bytes.len() {
            if bytes[i] == b']' && bytes[i + 1] == b'(' {
                let start = i + 2;
                let mut depth = 1usize;
                let mut end = start;
                while end < bytes.len() && depth > 0 {
                    if bytes[end] == b'(' {
                        depth += 1;
                    } else if bytes[end] == b')' {
                        depth -= 1;
                    }
                    end += 1;
                }
                if depth == 0
                    && let Ok(raw_target) = std::str::from_utf8(&bytes[start..end - 1])
                {
                    let target = raw_target
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .split('#')
                        .next()
                        .unwrap_or("")
                        .split('?')
                        .next()
                        .unwrap_or("");
                    let is_external = target.is_empty()
                        || target.starts_with("http://")
                        || target.starts_with("https://")
                        || target.starts_with("mailto:")
                        || target.starts_with("data:")
                        || target.starts_with('/');
                    if !is_external {
                        links.push(target.to_owned());
                    }
                }
                i = end;
                continue;
            }
            i += 1;
        }
    }
    links
}

#[test]
fn markdown_relative_links_and_subsystem_code_paths_resolve_on_disk() {
    let root = workspace_root();
    let mut md_files = vec![
        root.join("README.md"),
        root.join("README.zh-CN.md"),
        root.join("AGENTS.md"),
        root.join("CLAUDE.md"),
        root.join("LESSONS.md"),
        root.join("CHANGELOG.md"),
    ];
    collect_md_files(&root.join("docs"), &mut md_files);

    let mut broken: Vec<(String, String)> = Vec::new();
    for md_file in &md_files {
        let Ok(content) = fs::read_to_string(md_file) else {
            continue;
        };
        let parent = md_file.parent().unwrap_or(&root);
        let rel_doc = md_file
            .strip_prefix(&root)
            .unwrap_or(md_file)
            .to_string_lossy()
            .replace('\\', "/");

        for target in extract_markdown_relative_links(&content) {
            let candidate = parent.join(&target);
            let root_candidate = root.join(&target);
            if !candidate.exists() && !root_candidate.exists() {
                broken.push((rel_doc.clone(), target));
            }
        }

        // Also validate inline backtick `crates/.../*.rs` paths in docs (skipping brace globs).
        if rel_doc.starts_with("docs/") {
            let mut rest = content.as_str();
            while let Some(open) = rest.find('`') {
                let after_open = &rest[open + 1..];
                let Some(close) = after_open.find('`') else {
                    break;
                };
                let token = after_open[..close].trim();
                rest = &after_open[close + 1..];
                if token.starts_with("crates/")
                    && !token.contains('{')
                    && !token.contains('*')
                    && !token.contains(' ')
                    && !token.contains("::")
                {
                    let clean = token.split(':').next().unwrap_or(token);
                    if !root.join(clean).exists() {
                        broken.push((rel_doc.clone(), token.to_owned()));
                    }
                }
            }
        }
    }

    assert!(
        broken.is_empty(),
        "broken relative links or missing source paths in documentation: {broken:?}"
    );
}

#[test]
fn lessons_referenced_axiom_tests_exist_in_axiom_suite() {
    let root = workspace_root();
    let lessons = fs::read_to_string(root.join("LESSONS.md")).unwrap_or_default();

    let mut test_files = Vec::new();
    collect_rs_files(&root.join("crates/cbx-domain/tests"), &mut test_files);
    let mut all_test_src = String::new();
    for tf in test_files {
        all_test_src.push_str(&fs::read_to_string(tf).unwrap_or_default());
        all_test_src.push('\n');
    }

    let mut cited_tests = Vec::new();
    for line in lessons.lines() {
        if let Some((_, tail)) = line.split_once("已固化为") {
            let mut rest = tail;
            while let Some(open) = rest.find('`') {
                let after = &rest[open + 1..];
                let Some(close) = after.find('`') else {
                    break;
                };
                let ident = after[..close].trim();
                rest = &after[close + 1..];
                if !ident.is_empty() && ident.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    cited_tests.push(ident.to_owned());
                }
            }
        }
    }

    assert!(
        !cited_tests.is_empty(),
        "expected `LESSONS.md` to cite enforced axiom test functions"
    );
    for test_fn in cited_tests {
        let needle = format!("fn {test_fn}(");
        assert!(
            all_test_src.contains(&needle),
            "`LESSONS.md` cites non-existent axiom test `{test_fn}` (update `LESSONS.md` or restore the test)"
        );
    }
}

fn extract_cli_table_flags_from_doc(doc_raw: &str) -> BTreeSet<String> {
    let mut flags = BTreeSet::new();
    for line in doc_raw.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('|') {
            continue;
        }
        let first_col = trimmed.split('|').nth(1).unwrap_or("").trim();
        let mut rest = first_col;
        while let Some(open) = rest.find('`') {
            let after = &rest[open + 1..];
            let Some(close) = after.find('`') else {
                break;
            };
            let snippet = after[..close].trim();
            rest = &after[close + 1..];
            for tok in snippet.split(|c: char| c.is_whitespace() || c == ',') {
                if tok.starts_with('-') && tok.len() >= 2 && tok != "--" {
                    flags.insert(tok.to_owned());
                }
            }
        }
    }
    flags
}

#[test]
fn declarative_cli_spec_stays_synced_with_help_and_bilingual_website_docs() {
    let root = workspace_root();
    let help = render_cli_help("clipboardx", "0.8.20");

    let mut expected_public_flags = BTreeSet::new();
    for spec in public_cli_option_specs() {
        expected_public_flags.insert(spec.primary_flag.to_owned());
        assert!(
            help.contains(spec.primary_flag),
            "`--help` missing public CLI option `{}`",
            spec.primary_flag
        );
        for &alias in spec.aliases {
            expected_public_flags.insert(alias.to_owned());
            assert!(
                help.contains(alias),
                "`--help` missing public CLI alias `{alias}`"
            );
        }
        if let Some(hint) = spec.value_hint {
            assert!(
                help.contains(&format!("{} {hint}", spec.primary_flag)),
                "`--help` missing value hint `{} {hint}`",
                spec.primary_flag
            );
        }
    }

    let en_cli_path = root.join("website/src/content/docs/en/cli.md");
    let zh_cli_path = root.join("website/src/content/docs/zh/cli.md");
    if en_cli_path.is_file() && zh_cli_path.is_file() {
        let en_cli = fs::read_to_string(&en_cli_path).unwrap_or_default();
        let zh_cli = fs::read_to_string(&zh_cli_path).unwrap_or_default();

        let en_flags = extract_cli_table_flags_from_doc(&en_cli);
        let zh_flags = extract_cli_table_flags_from_doc(&zh_cli);
        assert_eq!(
            en_flags, zh_flags,
            "English and Chinese website `cli.md` option tables drifted apart"
        );
        for spec in public_cli_option_specs() {
            if let Some(hint) = spec.value_hint {
                assert!(
                    en_cli.contains(&format!("{} {hint}", spec.primary_flag))
                        && zh_cli.contains(&format!("{} {hint}", spec.primary_flag)),
                    "`website/src/content/docs/{{en,zh}}/cli.md` must document `{} {hint}`",
                    spec.primary_flag
                );
            }
        }
        assert_eq!(
            en_flags, expected_public_flags,
            "`website/src/content/docs/en/cli.md` option table must match `cbx_config::public_cli_option_specs()` 1:1"
        );
        for flag in &en_flags {
            assert!(
                find_cli_option_spec(flag).is_some(),
                "website `cli.md` documents unregistered CLI flag `{flag}`"
            );
        }
    }
}
