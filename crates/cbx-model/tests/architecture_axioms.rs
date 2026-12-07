//! Workspace-wide architecture axiom gates enforcing the 44-crate strict DAG,
//! physical OS platform isolation, unsafe-code quarantine, zero-clippy-allow discipline,
//! lean UI dependencies, high-cohesion file line budget, and bilingual locale symmetry.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SOURCE_FILE_LINES: usize = 1_500;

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
    let mut sorted: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    sorted.sort();
    for path in sorted {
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

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn parse_workspace_members(root: &Path) -> Vec<String> {
    let raw = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    let mut members = Vec::new();
    let mut in_members = false;
    for raw_line in raw.lines() {
        let t = strip_toml_comment(raw_line).trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with("members") && t.contains('[') {
            in_members = true;
            if t.contains(']') {
                break;
            }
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

#[derive(Debug, Default)]
struct CrateManifest {
    name: String,
    inherits_workspace_lints: bool,
    all_deps: BTreeSet<String>,
    unconditional_deps: BTreeSet<String>,
}

fn parse_crate_manifest(crate_dir: &Path) -> CrateManifest {
    let raw = fs::read_to_string(crate_dir.join("Cargo.toml")).unwrap_or_default();
    let mut out = CrateManifest::default();
    let mut section = String::new();

    for raw_line in raw.lines() {
        let t = strip_toml_comment(raw_line).trim();
        if t.is_empty() {
            continue;
        }
        if t.starts_with('[') && t.ends_with(']') {
            section = t[1..t.len() - 1].trim().to_owned();
            continue;
        }
        if section == "package"
            && let Some(rest) = t.strip_prefix("name")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            out.name = val.trim().trim_matches('"').to_owned();
            continue;
        }
        if section == "lints"
            && let Some(rest) = t.strip_prefix("workspace")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && val.trim() == "true"
        {
            out.inherits_workspace_lints = true;
            continue;
        }
        let is_prod_deps = section == "dependencies"
            || (section.starts_with("target.") && section.ends_with(".dependencies"));
        if is_prod_deps && let Some((lhs, _)) = t.split_once('=') {
            let dep_name = lhs
                .trim()
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches('"');
            if !dep_name.is_empty() {
                out.all_deps.insert(dep_name.to_owned());
                if section == "dependencies" {
                    out.unconditional_deps.insert(dep_name.to_owned());
                }
            }
        }
    }
    out
}

fn expected_platform_contracts(crate_name: &str) -> Option<BTreeSet<String>> {
    let contracts = if let Some(cap) = crate_name
        .strip_prefix("cbx-win-")
        .or_else(|| crate_name.strip_prefix("cbx-macos-"))
    {
        vec![cap]
    } else if let Some(cap) = crate_name.strip_prefix("cbx-linux-x11-") {
        match cap {
            "input-drag" => vec!["input", "drag"],
            "window-frame" => vec!["window-frame"],
            "window-focus" => vec!["window-focus"],
            "clipboard" => vec!["clipboard"],
            _ => return None,
        }
    } else if let Some(cap) = crate_name.strip_prefix("cbx-linux-wayland-") {
        match cap {
            "input-drag" => vec!["input", "drag"],
            "window" => vec!["window-frame", "window-focus"],
            "clipboard" => vec!["clipboard"],
            _ => return None,
        }
    } else {
        let cap = crate_name.strip_prefix("cbx-linux-")?;
        match cap {
            "display" => vec!["display"],
            "desktop" => vec!["desktop"],
            "system" => vec!["system"],
            _ => return None,
        }
    };

    Some(
        contracts
            .into_iter()
            .map(|c| format!("cbx-plat-{c}"))
            .collect(),
    )
}

#[test]
fn workspace_converges_to_exact_44_crates_with_zero_legacy_crates() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);
    assert_eq!(
        members.len(),
        44,
        "workspace must contain exactly 44 crates, found {}: {:?}",
        members.len(),
        members
    );
    for member in &members {
        assert!(
            !member.contains("clipboardx-"),
            "legacy monolithic crate still present in workspace: {member}"
        );
    }
    assert!(
        !root
            .join("crates")
            .read_dir()
            .into_iter()
            .flatten()
            .any(|entry| {
                entry
                    .ok()
                    .and_then(|e| e.file_name().into_string().ok())
                    .is_some_and(|name| name.starts_with("clipboardx-"))
            }),
        "legacy `crates/clipboardx-*` directory still exists on disk"
    );
}

#[test]
fn strict_44_crate_dag_and_zero_lateral_platform_dependencies() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);
    let mut manifests: BTreeMap<String, (String, CrateManifest)> = BTreeMap::new();

    for member in &members {
        let m = parse_crate_manifest(&root.join(member));
        assert!(
            !m.name.is_empty(),
            "missing package.name in {member}/Cargo.toml"
        );
        assert!(
            m.inherits_workspace_lints,
            "crate `{}` ({member}) must inherit `[lints] workspace = true`",
            m.name
        );
        manifests.insert(m.name.clone(), (member.clone(), m));
    }

    let internal_names: BTreeSet<String> = manifests.keys().cloned().collect();
    assert_eq!(internal_names.len(), 44);

    let os_impl_names: BTreeSet<String> = manifests
        .iter()
        .filter(|(_, (path, _))| {
            path.starts_with("crates/platform/win/")
                || path.starts_with("crates/platform/macos/")
                || path.starts_with("crates/platform/linux/")
        })
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(
        os_impl_names.len(),
        26,
        "expected 26 OS platform micro-crates (8 Win + 8 macOS + 10 Linux)"
    );

    let contract_names: BTreeSet<String> = manifests
        .iter()
        .filter(|(_, (path, _))| path.starts_with("crates/platform/contracts/"))
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(
        contract_names.len(),
        8,
        "expected 8 platform contract crates"
    );

    for (name, (_, manifest)) in &manifests {
        let internal_deps: BTreeSet<String> = manifest
            .all_deps
            .intersection(&internal_names)
            .cloned()
            .collect();

        if name == "cbx-model" {
            assert!(
                internal_deps.is_empty(),
                "cbx-model must have zero internal dependencies, found {internal_deps:?}"
            );
        } else if contract_names.contains(name) {
            assert_eq!(
                internal_deps,
                BTreeSet::from(["cbx-model".to_owned()]),
                "contract crate `{name}` must depend internally only on `cbx-model`"
            );
        } else if os_impl_names.contains(name) {
            let Some(expected_contracts) = expected_platform_contracts(name) else {
                panic!("missing platform contract mapping for `{name}`");
            };
            let mut expected = expected_contracts;
            expected.insert("cbx-model".to_owned());
            assert_eq!(
                internal_deps, expected,
                "platform micro-crate `{name}` must depend internally only on `cbx-model` and its own contracts"
            );
        } else if name == "cbx-platform-bundle" {
            let unconditional_internal: BTreeSet<String> = manifest
                .unconditional_deps
                .intersection(&internal_names)
                .cloned()
                .collect();
            let mut expected_uncond = contract_names.clone();
            expected_uncond.insert("cbx-model".to_owned());
            assert_eq!(
                unconditional_internal, expected_uncond,
                "cbx-platform-bundle unconditional internal deps must be `cbx-model` + 8 contract crates (OS micro-crates must stay cfg-gated)"
            );
        } else {
            for dep in &internal_deps {
                assert!(
                    !os_impl_names.contains(dep),
                    "non-bundle crate `{name}` must never depend directly on OS micro-crate `{dep}`"
                );
            }
            let allowed: BTreeSet<&str> = match name.as_str() {
                "cbx-storage-blob" | "cbx-storage-sqlite" | "cbx-ocr" | "cbx-shell-fsm"
                | "cbx-ui-primitives" => BTreeSet::from(["cbx-model"]),
                "cbx-updater" => BTreeSet::from(["cbx-model", "cbx-plat-system"]),
                "cbx-engine" => {
                    BTreeSet::from(["cbx-model", "cbx-storage-blob", "cbx-storage-sqlite"])
                }
                "cbx-app" => {
                    let mut set = BTreeSet::from([
                        "cbx-model",
                        "cbx-platform-bundle",
                        "cbx-storage-blob",
                        "cbx-storage-sqlite",
                        "cbx-ocr",
                        "cbx-updater",
                        "cbx-engine",
                        "cbx-shell-fsm",
                        "cbx-ui-primitives",
                    ]);
                    for c in &contract_names {
                        set.insert(c.as_str());
                    }
                    set
                }
                other => panic!("unexpected workspace crate `{other}`"),
            };
            for dep in &internal_deps {
                assert!(
                    allowed.contains(dep.as_str()),
                    "crate `{name}` has forbidden internal dependency `{dep}`"
                );
            }
        }
    }
}

#[test]
fn unsafe_code_strictly_quarantined_to_os_micro_crates() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);

    for member in members {
        let is_os_impl = member.starts_with("crates/platform/win/")
            || member.starts_with("crates/platform/macos/")
            || member.starts_with("crates/platform/linux/");
        if is_os_impl {
            continue;
        }
        let crate_dir = root.join(&member);
        for entry_rel in ["src/lib.rs", "src/main.rs"] {
            let entry = crate_dir.join(entry_rel);
            if entry.exists() {
                let content = fs::read_to_string(&entry).unwrap_or_default();
                assert!(
                    content.contains("#![forbid(unsafe_code)]"),
                    "safe crate `{member}` must declare `#![forbid(unsafe_code)]` in {:?}",
                    entry
                );
            }
        }
    }
}

fn is_allowed_windows_subsystem_attr(raw_line: &str) -> bool {
    let without_comment = raw_line.split("//").next().unwrap_or("");
    let compact: String = without_comment
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    compact.starts_with("#![cfg_attr(")
        && compact.contains("target_os=\"windows\"")
        && compact.ends_with(",windows_subsystem=\"windows\")]")
}

#[test]
fn non_platform_crates_contain_zero_target_os_conditionals() {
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
        let is_app_main = file.ends_with(Path::new("cbx-app").join("src").join("main.rs"));
        let content = fs::read_to_string(&file).unwrap_or_default();
        for (idx, line) in content.lines().enumerate() {
            if is_app_main && is_allowed_windows_subsystem_attr(line) {
                continue;
            }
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

        if file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "architecture_axioms.rs")
        {
            continue;
        }

        assert!(
            !content.contains(forbidden_allow) && !content.contains(forbidden_inner_allow),
            "forbidden clippy allow attribute found in {:?}",
            file
        );

        for (idx, line) in content.lines().enumerate() {
            let code = line.split("//").next().unwrap_or("");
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
fn lean_dependencies_and_app_zero_rusqlite() {
    let root = workspace_root();
    let root_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap_or_default();
    for (idx, line) in root_toml.lines().enumerate() {
        let code = strip_toml_comment(line);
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
        assert!(
            !code.contains("tracing-appender"),
            "tracing-appender must stay stripped in Cargo.toml:{}",
            idx + 1
        );
        for forbidden_clip in ["clipboard-rs", "clipboard-win", "arboard"] {
            assert!(
                !code.contains(forbidden_clip),
                "black-box clipboard dependency `{forbidden_clip}` is forbidden in Cargo.toml:{}",
                idx + 1
            );
        }
    }

    let gpui_kit_line = root_toml
        .lines()
        .map(strip_toml_comment)
        .find(|line| line.trim_start().starts_with("gpui-kit"))
        .unwrap_or("");
    assert!(
        gpui_kit_line.contains("default-features = false")
            && gpui_kit_line.contains("\"gpui-pre\"")
            && gpui_kit_line.contains("\"component\"")
            && gpui_kit_line.contains("\"x11\"")
            && !gpui_kit_line.contains("\"assets\""),
        "gpui-kit must disable default features and explicitly enable gpui-pre + component + x11 without assets"
    );

    let tray_line = root_toml
        .lines()
        .map(strip_toml_comment)
        .find(|line| line.trim_start().starts_with("tray-icon"))
        .unwrap_or("");
    assert!(
        tray_line.contains("default-features = false") && !tray_line.contains("libappindicator"),
        "tray-icon must disable default features and never pull GTK/libappindicator"
    );

    let ksni_line = root_toml
        .lines()
        .map(strip_toml_comment)
        .find(|line| line.trim_start().starts_with("ksni"))
        .unwrap_or("");
    assert!(
        ksni_line.contains("default-features = false")
            && ksni_line.contains("\"blocking\"")
            && ksni_line.contains("\"async-io\"")
            && !ksni_line.contains("\"tokio\""),
        "ksni must disable default tokio feature and enable blocking + async-io"
    );

    if let Some(zbus_line) = root_toml
        .lines()
        .map(strip_toml_comment)
        .find(|line| line.trim_start().starts_with("zbus"))
    {
        assert!(
            zbus_line.contains("default-features = false")
                && zbus_line.contains("\"async-io\"")
                && !zbus_line.contains("\"tokio\""),
            "zbus must disable default tokio feature and use async-io"
        );
    }

    let lock = fs::read_to_string(root.join("Cargo.lock")).unwrap_or_default();
    for forbidden_pkg in [
        "enigo",
        "syntect",
        "tracing-appender",
        "libappindicator",
        "clipboard-rs",
        "clipboard-win",
        "arboard",
    ] {
        assert!(
            !lock.contains(&format!("name = \"{forbidden_pkg}\"")),
            "Cargo.lock must never resolve `{forbidden_pkg}`"
        );
    }

    for pkg_block in lock.split("[[package]]").skip(1) {
        let pkg_name = pkg_block
            .lines()
            .find_map(|line| line.trim().strip_prefix("name = \"")?.strip_suffix('"'))
            .unwrap_or("");
        let is_guarded_pkg = pkg_name.starts_with("cbx-") || matches!(pkg_name, "ksni" | "zbus");
        if is_guarded_pkg {
            assert!(
                !pkg_block.contains("\"tokio\"") && !pkg_block.contains("\"tokio "),
                "Package `{pkg_name}` in Cargo.lock must never pull in `tokio`"
            );
        }
    }

    let app_manifest = parse_crate_manifest(&root.join("crates/cbx-app"));
    assert!(
        !app_manifest.all_deps.contains("rusqlite"),
        "cbx-app must never depend directly on rusqlite"
    );

    let linux_desktop = parse_crate_manifest(&root.join("crates/platform/linux/cbx-linux-desktop"));
    for forbidden in ["tray-icon", "gtk", "libappindicator"] {
        assert!(
            !linux_desktop.all_deps.contains(forbidden),
            "cbx-linux-desktop must use pure D-Bus ksni and never depend on `{forbidden}`"
        );
    }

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
        "assets/brand/clipboardx.ico",
        "assets/brand/tray_icon_64.png",
    ] {
        assert!(
            root.join(required).is_file(),
            "required governance or brand file missing: {required}"
        );
    }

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
}

#[test]
fn platform_micro_crates_enforce_safety_comments_xinitthreads_and_clean_comments() {
    let root = workspace_root();
    let mut os_files = Vec::new();
    for dir in [
        "crates/platform/win",
        "crates/platform/macos",
        "crates/platform/linux",
    ] {
        collect_rs_files(&root.join(dir), &mut os_files);
    }

    for file in &os_files {
        let content = fs::read_to_string(file).unwrap_or_default();
        if content.contains("XOpenDisplay") {
            assert!(
                content.contains("XInitThreads"),
                "X11 source file {:?} calls XOpenDisplay without ensuring XInitThreads",
                file
            );
        }

        let lines: Vec<&str> = content.lines().collect();
        for (idx, raw_line) in lines.iter().enumerate() {
            let code = raw_line.split("//").next().unwrap_or("").trim();
            if code.is_empty()
                || code.starts_with("#![allow(unsafe_code)]")
                || code.starts_with("unsafe extern")
            {
                continue;
            }
            let is_unsafe_fn_sig = code.starts_with("unsafe fn ")
                || code.starts_with("pub unsafe fn ")
                || code.contains(") unsafe fn ")
                || code.contains("extern ");
            let is_unsafe_block_or_impl = !is_unsafe_fn_sig
                && (code.starts_with("unsafe {")
                    || code.starts_with("unsafe{")
                    || code == "unsafe"
                    || code.contains(" unsafe {")
                    || code.contains("(unsafe {")
                    || code.contains("= unsafe {")
                    || code.starts_with("unsafe impl ")
                    || code.contains(" unsafe impl "));
            if is_unsafe_block_or_impl {
                let start = idx.saturating_sub(8);
                let has_safety_doc = lines[start..=idx]
                    .iter()
                    .any(|prev| prev.contains("// SAFETY:"));
                assert!(
                    has_safety_doc,
                    "missing `// SAFETY:` justification before unsafe block/impl at {:?}:{}",
                    file,
                    idx + 1
                );
            }
        }
    }

    let mut all_files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut all_files);
    let banned_markers = [
        concat!("Wave", " 0"),
        concat!("Wave", " 1"),
        concat!("Wave", " 2"),
        concat!("Phase", " 1"),
        concat!("Phase", " 2"),
        concat!("v2-", "next"),
        concat!("Plan", " A"),
    ];
    for file in all_files {
        if file
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n == "architecture_axioms.rs")
        {
            continue;
        }
        let content = fs::read_to_string(&file).unwrap_or_default();
        for marker in banned_markers {
            assert!(
                !content.contains(marker),
                "internal planning codename `{marker}` must not appear in {:?}",
                file
            );
        }
    }
}

#[test]
fn cbx_app_enforces_single_focus_driver_single_storage_boundary_and_binary_name() {
    let root = workspace_root();
    let app_cargo = fs::read_to_string(root.join("crates/cbx-app/Cargo.toml")).unwrap_or_default();
    assert!(
        app_cargo.contains("[[bin]]") && app_cargo.contains("name = \"clipboardx\""),
        "cbx-app/Cargo.toml must declare `[[bin]] name = \"clipboardx\"`"
    );

    // Verify Settings UI consumes tri-state `CapabilityState` gates instead of assuming uniform capabilities.
    let mut settings_files = Vec::new();
    collect_rs_files(
        &root.join("crates/cbx-app/src/settings"),
        &mut settings_files,
    );
    let mut combined_settings = String::new();
    for f in settings_files {
        combined_settings.push_str(&fs::read_to_string(f).unwrap_or_default());
        combined_settings.push('\n');
    }
    for required_gate in [
        "global_hotkey_state()",
        "auto_paste_state()",
        "foreground_caret_state()",
        "clipboard_watch_state()",
        "capture_protection_state()",
        "secret_store_state()",
    ] {
        assert!(
            combined_settings.contains(required_gate),
            "cbx-app settings UI must consume tri-state capability gate `{required_gate}`"
        );
    }
    // Verify resident main-window reuse, foreground focus restoration ordering before panel hide,
    // and read-only IME `is_composing()` guards across `cbx-app`.
    let effect_exec = fs::read_to_string(root.join("crates/cbx-app/src/shell/effect_executor.rs"))
        .unwrap_or_default();
    assert!(
        effect_exec.contains("set_main_window_visible(false)"),
        "effect_executor.rs must hide the resident main window via `set_main_window_visible(false)`"
    );

    let focus_ctrl = fs::read_to_string(root.join("crates/cbx-app/src/shell/focus_controller.rs"))
        .unwrap_or_default();
    let after_paste_start = focus_ctrl.find("fn handle_after_paste").unwrap_or(0);
    let after_paste_body = &focus_ctrl[after_paste_start..];
    let restore_pos = after_paste_body.find("restore_foreground_now()");
    let hide_pos = after_paste_body.find("hide_panel(");
    assert!(
        matches!((restore_pos, hide_pos), (Some(r), Some(h)) if r < h),
        "handle_after_paste must call `restore_foreground_now()` before `hide_panel()` while ClipboardX still holds foreground permission"
    );

    let history_actions =
        fs::read_to_string(root.join("crates/cbx-app/src/history/actions.rs")).unwrap_or_default();
    assert!(
        history_actions.contains("is_composing()"),
        "history/actions.rs must guard key handling with `InputState::is_composing()`"
    );

    for forbidden_dep in [
        "rust-i18n",
        "tracing-appender",
        "syntect",
        "rusqlite",
        "gpui-kit-assets",
    ] {
        assert!(
            !app_cargo.contains(forbidden_dep),
            "cbx-app/Cargo.toml must not depend on `{forbidden_dep}`"
        );
    }

    let app_src = root.join("crates/cbx-app/src");
    let mut app_files = Vec::new();
    collect_rs_files(&app_src, &mut app_files);

    for file in app_files {
        let rel = file
            .strip_prefix(&app_src)
            .unwrap_or(&file)
            .to_string_lossy()
            .replace('\\', "/");
        let content = fs::read_to_string(&file).unwrap_or_default();

        for (idx, raw_line) in content.lines().enumerate() {
            let code = raw_line.split("//").next().unwrap_or("");
            if rel != "focus_driver.rs" {
                assert!(
                    !code.contains("window.focus(") && !code.contains(".focus(window,"),
                    "focus transfer outside `focus_driver.rs` is forbidden at {rel}:{}",
                    idx + 1
                );
            }
            if rel != "runtime/storage_worker.rs" {
                for store_ctor in [
                    "HistoryStore::open",
                    "VaultStore::new",
                    "BlobStore::new",
                    "OsSecretStore::",
                ] {
                    assert!(
                        !code.contains(store_ctor),
                        "storage construction `{store_ctor}` outside `runtime/storage_worker.rs` is forbidden at {rel}:{}",
                        idx + 1
                    );
                }
            }
        }
    }
}

#[test]
fn linux_session_sandbox_provides_wl_seat_and_isolates_wayland_client_env() {
    let root = workspace_root();
    let script_path = root.join("tools/linux-sandbox/verify-linux-sessions.sh");
    let script = fs::read_to_string(&script_path).unwrap_or_default();
    assert!(
        !script.is_empty(),
        "Linux dual-session verification script must exist at {:?}",
        script_path
    );
    assert!(
        !script.contains("--backend=headless-backend.so"),
        "Weston `headless-backend.so` omits `wl_seat` and breaks GPUI Wayland initialization"
    );
    assert!(
        script.contains("--backend=x11-backend.so") && script.contains("--use-pixman"),
        "Wayland smoke sandbox must host Weston via `x11-backend.so --use-pixman` so `wl_seat` is exposed without GPU hardware"
    );
    assert!(
        script.contains("env -u DISPLAY") && script.contains("WAYLAND_DISPLAY=cbx-wl-0"),
        "Wayland smoke sandbox must strip `DISPLAY` from the ClipboardX process so GPUI connects strictly over Wayland"
    );
}
