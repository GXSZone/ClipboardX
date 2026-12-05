//! Workspace-wide architecture axiom gates enforcing the 44-crate strict DAG,
//! physical OS platform isolation, unsafe-code quarantine, zero-clippy-allow discipline,
//! lean UI dependencies, and single-focus-driver invariants.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .unwrap_or(manifest)
}

fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && matches!(name, "target" | ".git" | "node_modules")
            {
                continue;
            }
            collect_rs_files(&path, out);
        } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

fn parse_workspace_members(root: &Path) -> Vec<String> {
    let toml_path = root.join("Cargo.toml");
    let raw = fs::read_to_string(&toml_path).unwrap_or_default();
    let mut members = Vec::new();
    let mut in_members = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("members") && t.contains('[') {
            in_members = true;
            continue;
        }
        if in_members {
            if t.starts_with(']') {
                break;
            }
            if let Some(start) = t.find('"')
                && let Some(end) = t[start + 1..].find('"')
            {
                members.push(t[start + 1..start + 1 + end].to_owned());
            }
        }
    }
    members
}

fn parse_crate_dependencies(crate_dir: &Path) -> BTreeSet<String> {
    let raw = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap_or_default();
    let mut deps = BTreeSet::new();
    let mut in_deps = false;
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_deps = t.ends_with("dependencies]") && !t.contains("dev-dependencies");
            continue;
        }
        if in_deps && !t.is_empty() && !t.starts_with('#') {
            if let Some((name, _)) = t.split_once('=') {
                deps.insert(name.trim().to_owned());
            } else if let Some((name, _)) = t.split_once('.') {
                deps.insert(name.trim().to_owned());
            }
        }
    }
    deps
}

#[test]
fn axiom_01_workspace_converges_to_exact_44_crates_with_zero_legacy_crates() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);
    assert_eq!(
        members.len(),
        44,
        "workspace must contain exactly 44 crates, found {}: {:?}",
        members.len(),
        members
    );
    for m in &members {
        assert!(
            !m.contains("clipboardx-"),
            "legacy monolithic crate still present in workspace: {m}"
        );
    }
}

#[test]
fn axiom_02_platform_micro_crates_have_zero_lateral_dependencies() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);
    let impl_crates: BTreeMap<String, PathBuf> = members
        .iter()
        .filter(|m| {
            m.starts_with("crates/platform/win/")
                || m.starts_with("crates/platform/macos/")
                || m.starts_with("crates/platform/linux/")
        })
        .filter_map(|m| {
            let name = m.rsplit('/').next()?.to_owned();
            Some((name, root.join(m)))
        })
        .collect();

    assert_eq!(
        impl_crates.len(),
        26,
        "expected 26 OS-specific platform micro-crates (8 Win + 8 macOS + 10 Linux)"
    );

    for (name, dir) in &impl_crates {
        let deps = parse_crate_dependencies(dir);
        for dep in &deps {
            assert!(
                !impl_crates.contains_key(dep),
                "platform micro-crate `{name}` must not depend laterally on sibling `{dep}`"
            );
        }
    }
}

#[test]
fn axiom_03_unsafe_code_strictly_quarantined_to_os_micro_crates() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);

    for member in members {
        let is_os_impl = member.starts_with("crates/platform/win/")
            || member.starts_with("crates/platform/macos/")
            || member.starts_with("crates/platform/linux/");
        let crate_dir = root.join(&member);
        if !is_os_impl {
            let entry = if crate_dir.join("src/lib.rs").exists() {
                crate_dir.join("src/lib.rs")
            } else {
                crate_dir.join("src/main.rs")
            };
            let content = fs::read_to_string(&entry).unwrap_or_default();
            assert!(
                content.contains("#![forbid(unsafe_code)]"),
                "safe crate `{member}` must declare `#![forbid(unsafe_code)]` in {:?}",
                entry
            );
        }
    }
}

#[test]
fn axiom_04_non_platform_crates_contain_zero_target_os_conditionals() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);
    let mut files = Vec::new();
    for member in members {
        if member.starts_with("crates/platform/") {
            continue;
        }
        collect_rs_files(&root.join(&member).join("src"), &mut files);
    }
    for file in files {
        let content = fs::read_to_string(&file).unwrap_or_default();
        for (idx, line) in content.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            let has_cfg_target_os = code.contains("target_os =")
                || code.contains("target_os=")
                || code.contains("cfg(target_os")
                || code.contains("cfg!(target_os");
            assert!(
                !has_cfg_target_os,
                "non-platform crate file {:?}:{} must not branch on `target_os`",
                file,
                idx + 1
            );
        }
    }
}

#[test]
fn axiom_05_zero_clippy_allows_and_zero_const_chunks_exact() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    let forbidden_allow = concat!("#[allow(", "clippy::");

    for file in files {
        if file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "architecture_axioms.rs")
        {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap_or_default();
        assert!(
            !content.contains(forbidden_allow),
            "forbidden `{forbidden_allow}` found in {:?}",
            file
        );
        for (idx, line) in content.lines().enumerate() {
            if let Some(pos) = line.find(".chunks_exact(") {
                let after = &line[pos + ".chunks_exact(".len()..];
                if let Some(arg) = after.split(')').next() {
                    let trimmed = arg.trim();
                    assert!(
                        !trimmed.chars().all(|c| c.is_ascii_digit()) || trimmed.is_empty(),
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
fn axiom_06_lean_dependencies_forbid_enigo_syntect_and_assets_imports() {
    let root = workspace_root();
    let root_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    for (idx, line) in root_toml.lines().enumerate() {
        let code = line.split('#').next().unwrap_or("");
        assert!(
            !code.contains("enigo"),
            "enigo is strictly forbidden in Cargo.toml:{}",
            idx + 1
        );
        assert!(
            !code.contains("\"syntect\""),
            "unused syntect feature must stay stripped in Cargo.toml:{}",
            idx + 1
        );
    }

    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    assert!(
        !lock.contains("name = \"enigo\""),
        "Cargo.lock must not resolve enigo"
    );
    assert!(
        !lock.contains("name = \"syntect\""),
        "Cargo.lock must not resolve syntect"
    );

    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    for file in files {
        if file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "architecture_axioms.rs")
        {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap_or_default();
        for (idx, line) in content.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
            assert!(
                !code.contains("gpui_kit::assets") && !code.contains("gpui_kit_assets"),
                "bulk gpui-kit-assets must never be referenced in {:?}:{}",
                file,
                idx + 1
            );
        }
    }
}

#[test]
fn axiom_07_ui_crate_has_single_focus_driver_and_zero_rusqlite() {
    let root = workspace_root();
    let app_dir = root.join("crates/cbx-app");
    let deps = parse_crate_dependencies(&app_dir);
    assert!(
        !deps.contains("rusqlite"),
        "cbx-app must not depend directly on rusqlite"
    );

    let mut files = Vec::new();
    collect_rs_files(&app_dir.join("src"), &mut files);
    for file in files {
        let is_focus_driver = file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "focus_driver.rs");
        let content = fs::read_to_string(&file).unwrap_or_default();
        if !is_focus_driver {
            assert!(
                !content.contains("window.focus("),
                "only focus_driver.rs may invoke `window.focus(...)`; found violation in {:?}",
                file
            );
        }
    }
}

#[test]
fn axiom_08_governance_files_present_and_forbidden_dirs_absent() {
    let root = workspace_root();
    assert!(root.join("AGENTS.md").exists());
    assert!(root.join("LESSONS.md").exists());
    assert!(root.join("docs/code-standards.md").exists());
    assert!(root.join("assets/brand/app_icon_256.png").exists());
    assert!(root.join("assets/brand/tray_icon_64.png").exists());
    assert!(
        !root.join("docs/superpowers").exists(),
        "docs/superpowers is strictly forbidden"
    );
    assert!(
        !root.join("docs/arch-v2").exists(),
        "internal planning documents (docs/arch-v2) must not be committed to the repository"
    );
}

#[test]
fn axiom_09_high_cohesion_source_file_line_budget() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    for file in files {
        let lines = fs::read_to_string(&file)
            .map(|s| s.lines().count())
            .unwrap_or(0);
        assert!(
            lines <= 1_500,
            "file {:?} has {lines} lines (exceeds high-cohesion ceiling of 1,500 lines)",
            file
        );
    }
}
