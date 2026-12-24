//! Platform isolation, zero lateral sibling capability imports, unsafe quarantine, zero
//! `target_os` / `cfg(unix|windows)` in business crates, zero implicit
//! platform branching (`.is_wayland()` / `.is_x11()` / `OsKind::` match) in `cbx-app` and
//! `cbx-shell-fsm`, SAFETY comments, and three-OS packaging/sandbox verification gates.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    collect_rs_files, extract_referenced_segments_after_prefix, is_axioms_test_file,
    parse_workspace_members, strip_production_code, strip_rust_comments_and_strings,
    workspace_root,
};

/// Matches a `target_os` conditional once every whitespace character has been removed, so
/// tabs or line breaks inside the attribute can never hide the branch from the gate.
fn branches_on_target_os(compact: &str) -> bool {
    compact.contains("target_os=")
        || compact.contains("cfg(target_os")
        || compact.contains("cfg!(target_os")
}

/// Returns `true` when `code` contains an `unsafe` block, with or without a space before the
/// brace (`unsafe {` or `unsafe{`). Line prefix/suffix tests used to miss inline `unsafe{` and
/// any line that also mentioned `extern `.
fn has_unsafe_block(code: &str) -> bool {
    is_unsafe_keyword_followed_by(code, |next| next.starts_with('{'))
}

/// Returns `true` when `code` declares an `unsafe impl` block.
fn has_unsafe_impl(code: &str) -> bool {
    is_unsafe_keyword_followed_by(code, |next| next.starts_with("impl"))
}

/// Finds the `unsafe` keyword as a standalone word and applies `predicate` to the text that
/// follows it, so `unsafe fn` / `unsafe extern` modifiers are never mistaken for blocks and
/// identifiers such as `unsafe_flag` are never matched.
fn is_unsafe_keyword_followed_by(code: &str, predicate: impl Fn(&str) -> bool) -> bool {
    let mut rest = code;
    while let Some(pos) = rest.find("unsafe") {
        let starts_word = rest[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        let after = &rest[pos + "unsafe".len()..];
        let ends_word = after
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric() && c != '_');
        if starts_word && ends_word && predicate(after.trim_start()) {
            return true;
        }
        rest = after;
    }
    false
}

/// Collects every source file of the fault-domain module `name` under `parent`: the single
/// file `name.rs` and/or every file below the directory `name/`. A domain may grow from a
/// single file into a directory module without changing its isolation rules.
fn fault_domain_module_files(parent: &Path, name: &str) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let single = parent.join(format!("{name}.rs"));
    if single.is_file() {
        files.push(single);
    }
    collect_rs_files(&parent.join(name), &mut files);
    files
}

#[test]
fn platform_fault_domain_modules_have_zero_lateral_sibling_references() {
    let root = workspace_root();
    let eight_domains = [
        "clipboard",
        "desktop",
        "display",
        "drag",
        "focus",
        "input",
        "system",
        "window",
    ];
    let domain_set: BTreeSet<&str> = eight_domains.into_iter().collect();

    for (os_crate, self_crate_prefix) in [
        ("crates/platform/cbx-platform-win", "cbx_platform_win::"),
        ("crates/platform/cbx-platform-macos", "cbx_platform_macos::"),
    ] {
        let src_dir = root.join(os_crate).join("src");
        for domain in eight_domains {
            let files = fault_domain_module_files(&src_dir, domain);
            assert!(
                !files.is_empty(),
                "expected fault-domain module `{domain}` missing under {:?}",
                src_dir
            );
            for file in files {
                let code =
                    strip_rust_comments_and_strings(&fs::read_to_string(&file).unwrap_or_default());
                for prefix in ["crate::", "super::", self_crate_prefix] {
                    for seg in extract_referenced_segments_after_prefix(&code, prefix) {
                        if seg.as_str() != domain && domain_set.contains(seg.as_str()) {
                            panic!(
                                "lateral sibling reference forbidden: {:?} references sibling capability `{seg}` via `{prefix}`",
                                file
                            );
                        }
                    }
                }
            }
        }

        let mut ffi_files = Vec::new();
        collect_rs_files(&src_dir.join("ffi"), &mut ffi_files);
        assert!(
            !ffi_files.is_empty(),
            "`{os_crate}/src/ffi` must contain shared low-level FFI modules"
        );
        for ffi_file in ffi_files {
            let code =
                strip_rust_comments_and_strings(&fs::read_to_string(&ffi_file).unwrap_or_default());
            for seg in extract_referenced_segments_after_prefix(&code, "crate::") {
                assert!(
                    !domain_set.contains(seg.as_str()),
                    "upward dependency forbidden: FFI file {:?} must not reference capability module `{seg}`",
                    ffi_file
                );
            }
        }
    }

    let linux_src = root.join("crates/platform/cbx-platform-linux/src");
    let linux_groups: &[(&str, &[&str], &[&str])] = &[
        (
            "common",
            &["desktop", "display", "system"],
            &["x11", "wayland"],
        ),
        (
            "x11",
            &["clipboard", "drag", "focus", "input", "window"],
            &["common", "wayland"],
        ),
        (
            "wayland",
            &["clipboard", "input_drag", "window"],
            &["common", "x11"],
        ),
    ];

    for &(group_name, members, forbidden_top_groups) in linux_groups {
        let member_set: BTreeSet<&str> = members.iter().copied().collect();
        for &module_name in members {
            let files = fault_domain_module_files(&linux_src.join(group_name), module_name);
            assert!(
                !files.is_empty(),
                "expected Linux fault-domain module `{group_name}::{module_name}` missing"
            );
            for file in files {
                let code =
                    strip_rust_comments_and_strings(&fs::read_to_string(&file).unwrap_or_default());

                for forbidden_group in forbidden_top_groups {
                    for prefix in ["crate::", "cbx_platform_linux::"] {
                        for seg in extract_referenced_segments_after_prefix(&code, prefix) {
                            assert_ne!(
                                seg.as_str(),
                                *forbidden_group,
                                "cross-layer Linux reference forbidden: {:?} must not reference `{prefix}{forbidden_group}`",
                                file
                            );
                        }
                    }
                }

                let group_prefix = format!("crate::{group_name}::");
                let ext_group_prefix = format!("cbx_platform_linux::{group_name}::");
                for prefix in [group_prefix.as_str(), ext_group_prefix.as_str(), "super::"] {
                    for seg in extract_referenced_segments_after_prefix(&code, prefix) {
                        if seg.as_str() != module_name && member_set.contains(seg.as_str()) {
                            panic!(
                                "lateral Linux sibling reference forbidden: {:?} references sibling `{seg}` via `{prefix}`",
                                file
                            );
                        }
                    }
                }
            }
        }
    }

    let mut linux_ffi_files = Vec::new();
    collect_rs_files(&linux_src.join("ffi"), &mut linux_ffi_files);
    assert!(
        !linux_ffi_files.is_empty(),
        "`cbx-platform-linux/src/ffi` must contain shared X11/D-Bus/Wayland FFI modules"
    );
    for ffi_file in linux_ffi_files {
        let code =
            strip_rust_comments_and_strings(&fs::read_to_string(&ffi_file).unwrap_or_default());
        for seg in extract_referenced_segments_after_prefix(&code, "crate::") {
            assert!(
                !matches!(seg.as_str(), "common" | "x11" | "wayland"),
                "upward dependency forbidden: Linux FFI file {:?} must not reference `crate::{seg}`",
                ffi_file
            );
        }
    }
}

#[test]
fn counterexample_fault_domain_collector_covers_single_file_and_directory_modules() {
    let base = std::env::temp_dir().join(format!("cbx-fault-domain-{}", std::process::id()));
    let nested = base.join("focus").join("hooks");
    assert!(fs::create_dir_all(&nested).is_ok());
    for (rel, body) in [
        ("clipboard.rs", "pub fn read() {}"),
        ("focus.rs", "mod hooks;"),
        ("focus/hooks/mod.rs", "use crate::clipboard::read;"),
    ] {
        assert!(fs::write(base.join(rel), body).is_ok());
    }

    let clipboard = fault_domain_module_files(&base, "clipboard");
    assert_eq!(clipboard, vec![base.join("clipboard.rs")]);
    let focus = fault_domain_module_files(&base, "focus");
    assert_eq!(
        focus.len(),
        2,
        "single file plus nested directory files: {focus:?}"
    );
    let lateral = focus.iter().any(|file| {
        let code = strip_rust_comments_and_strings(&fs::read_to_string(file).unwrap_or_default());
        extract_referenced_segments_after_prefix(&code, "crate::").contains("clipboard")
    });
    assert!(
        lateral,
        "a lateral reference inside a nested domain file must be visible"
    );
    assert!(fault_domain_module_files(&base, "window").is_empty());
    assert!(fs::remove_dir_all(&base).is_ok());
}

#[test]
fn unsafe_code_strictly_quarantined_to_three_os_platform_crates() {
    let root = workspace_root();
    let members = parse_workspace_members(&root);

    for member in members {
        let is_os_impl = matches!(
            member.as_str(),
            "crates/platform/cbx-platform-win"
                | "crates/platform/cbx-platform-macos"
                | "crates/platform/cbx-platform-linux"
        );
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
    for member in &members {
        if member.starts_with("crates/platform/") {
            continue;
        }
        collect_rs_files(&root.join(member).join("src"), &mut files);
    }

    for file in files {
        let is_app_bin_entry = file.ends_with(Path::new("cbx-app").join("src").join("main.rs"));
        let raw = fs::read_to_string(&file).unwrap_or_default();
        let stripped = strip_rust_comments_and_strings(&raw);
        let mut whole_file = String::new();
        for (idx, (raw_line, code_line)) in raw.lines().zip(stripped.lines()).enumerate() {
            let compact: String = code_line.chars().filter(|c| !c.is_whitespace()).collect();
            if is_app_bin_entry && is_allowed_windows_subsystem_attr(raw_line) {
                continue;
            }
            assert!(
                !branches_on_target_os(&compact),
                "non-platform crate file {:?}:{} must not branch on `target_os`",
                file,
                idx + 1
            );
            whole_file.push_str(&compact);
        }
        // Backstop for an attribute split across lines in a way no single line reveals.
        assert!(
            !branches_on_target_os(&whole_file),
            "non-platform crate file {:?} must not branch on `target_os`",
            file
        );
    }
}

#[test]
fn business_and_ui_crates_forbid_os_family_cfg_and_implicit_platform_branching() {
    let root = workspace_root();

    // 1. Pure business, state-machine, and UI crates must contain zero `#[cfg(unix)]` or
    //    `#[cfg(windows)]` conditionals inside `src/`.
    for crate_dir in [
        "crates/cbx-domain",
        "crates/cbx-content",
        "crates/cbx-engine",
        "crates/cbx-sync",
        "crates/cbx-shell-fsm",
        "crates/cbx-ui-primitives",
        "crates/cbx-ui-core",
        "crates/cbx-ui-vault",
        "crates/cbx-ui-history",
        "crates/cbx-ui-settings",
        "crates/cbx-ui-shell",
        "crates/cbx-runtime",
        "crates/cbx-daemon",
        "crates/cbx-app",
    ] {
        let mut files = Vec::new();
        collect_rs_files(&root.join(crate_dir).join("src"), &mut files);
        for file in files {
            let code =
                strip_rust_comments_and_strings(&fs::read_to_string(&file).unwrap_or_default());
            for (idx, line) in code.lines().enumerate() {
                let compact: String = line.chars().filter(|c| !c.is_whitespace()).collect();
                let has_os_family_cfg = compact.contains("cfg(unix)")
                    || compact.contains("cfg(windows)")
                    || compact.contains("cfg!(unix)")
                    || compact.contains("cfg!(windows)")
                    || compact.contains("cfg(not(unix))")
                    || compact.contains("cfg(not(windows))");
                assert!(
                    !has_os_family_cfg,
                    "pure business/UI source {:?}:{} must not branch on `cfg(unix|windows)`",
                    file,
                    idx + 1
                );
            }
        }
    }

    // 2. `cbx-app` and `cbx-shell-fsm` production code must stay 100% capability-driven with
    //    zero direct `.is_wayland()`, `.is_x11()`, or `OsKind::` branching.
    for crate_dir in [
        "crates/cbx-runtime",
        "crates/cbx-daemon",
        "crates/cbx-app",
        "crates/cbx-shell-fsm",
        "crates/cbx-ui-core",
        "crates/cbx-ui-vault",
        "crates/cbx-ui-history",
        "crates/cbx-ui-settings",
        "crates/cbx-ui-shell",
    ] {
        let mut files = Vec::new();
        collect_rs_files(&root.join(crate_dir).join("src"), &mut files);
        for file in files {
            let rel = file
                .strip_prefix(&root)
                .unwrap_or(&file)
                .to_string_lossy()
                .replace('\\', "/");
            if rel.contains("headless_")
                || rel.ends_with("_tests.rs")
                || rel.ends_with("tests.rs")
                || rel.ends_with("test_hooks.rs")
                || rel.contains("/tests/")
            {
                continue;
            }
            let prod_code = strip_production_code(&fs::read_to_string(&file).unwrap_or_default());
            for (idx, line) in prod_code.lines().enumerate() {
                assert!(
                    !line.contains(".is_wayland()") && !line.contains(".is_x11()"),
                    "implicit session branching forbidden in production code {rel}:{}; expose a semantic capability on `PlatformCapabilities` instead",
                    idx + 1
                );
                assert!(
                    !line.contains("OsKind::Windows")
                        && !line.contains("OsKind::MacOs")
                        && !line.contains("OsKind::Linux"),
                    "implicit `OsKind::*` branching forbidden in production code {rel}:{}; sink OS-specific logic into `cbx-platform-*`",
                    idx + 1
                );
            }
        }
    }
}

#[test]
fn platform_crates_enforce_safety_comments_xinitthreads_zero_dbus_send_and_clean_comments() {
    let root = workspace_root();
    let mut os_files = Vec::new();
    for dir in [
        "crates/platform/cbx-platform-win",
        "crates/platform/cbx-platform-macos",
        "crates/platform/cbx-platform-linux",
    ] {
        collect_rs_files(&root.join(dir), &mut os_files);
    }

    let forbidden_dbus_cli = concat!("dbus-", "send");

    for file in &os_files {
        let content = fs::read_to_string(file).unwrap_or_default();
        if content.contains("XOpenDisplay") {
            assert!(
                content.contains("XInitThreads"),
                "X11 source file {:?} calls XOpenDisplay without ensuring XInitThreads",
                file
            );
        }
        assert!(
            !content.contains(forbidden_dbus_cli),
            "external `dbus-send` subprocess invocation is forbidden in {:?}; use pure-Rust `zbus` instead",
            file
        );

        let lines: Vec<&str> = content.lines().collect();
        let stripped = strip_rust_comments_and_strings(&content);
        for (idx, code_raw) in stripped.lines().enumerate() {
            let code = code_raw.trim();
            if code.is_empty()
                || code.starts_with("#![allow(unsafe_code)]")
                || code.starts_with("unsafe extern")
            {
                continue;
            }
            let is_unsafe_block_or_impl =
                has_unsafe_block(code) || has_unsafe_impl(code) || code == "unsafe";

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
        concat!("289:", "183"),
        concat!("Figma", " Page"),
        concat!("remember_", "main_window"),
        concat!("reset_", "main_window"),
        concat!("configure_", "pin_sticker_window"),
        concat!("register_", "hover_preview_window"),
        concat!("reset_", "hover_preview_window"),
        concat!("register_", "tray_popup_window"),
        concat!("reset_", "tray_popup_window"),
        concat!("PassiveOverlay", "Lease"),
        concat!(
            "should_release_passive_overlay_key_",
            "on_external_activity"
        ),
    ];
    for file in all_files {
        if is_axioms_test_file(&file) {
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
    assert!(
        !script.contains("clipboardx-daemon") && !script.contains("CLIPBOARDX_SINGLE_PROCESS"),
        "Linux session sandbox must exercise the single `clipboardx` binary only"
    );
}

#[test]
fn windows_msvc_cargo_config_enforces_static_crt_and_pe_import_gate() {
    let root = workspace_root();
    let cfg_path = root.join(".cargo/config.toml");
    let raw = fs::read_to_string(&cfg_path).unwrap_or_default();
    assert!(
        !raw.is_empty(),
        "Windows static-CRT Cargo configuration must exist at {:?}",
        cfg_path
    );
    assert!(
        raw.contains("[target.x86_64-pc-windows-msvc]")
            && raw.contains("[target.aarch64-pc-windows-msvc]")
            && raw.contains("+crt-static"),
        ".cargo/config.toml must enable `+crt-static` for Windows MSVC targets so portable binaries never require external VCRUNTIME140_1.dll"
    );

    let pe_gate = root.join("tools/windows-build/verify-pe-imports.py");
    assert!(
        pe_gate.is_file(),
        "Windows PE import-table gate script missing at {:?}",
        pe_gate
    );
    let ci_yml = fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap_or_default();
    let release_yml =
        fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap_or_default();
    assert!(
        ci_yml.contains("tools/windows-build/verify-pe-imports.py")
            && release_yml.contains("tools/windows-build/verify-pe-imports.py"),
        "both CI and Release workflows must run `tools/windows-build/verify-pe-imports.py` against Windows executables"
    );
}

#[test]
fn linux_appimage_release_workflow_packages_valid_png_diricon() {
    let root = workspace_root();
    let ci_yml = fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap_or_default();
    let probe_yml =
        fs::read_to_string(root.join(".github/workflows/platform-probe.yml")).unwrap_or_default();
    let release_yml =
        fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap_or_default();
    let dockerfile =
        fs::read_to_string(root.join("tools/linux-build/Dockerfile.glibc235")).unwrap_or_default();
    assert!(
        release_yml.contains("AppDir/.DirIcon")
            && release_yml.contains("AppDir/clipboardx.png")
            && release_yml.contains("b'\\x89PNG\\r\\n\\x1a\\n'"),
        ".github/workflows/release.yml must package and verify a PNG AppDir/.DirIcon for AppImageHub compliance"
    );
    assert!(
        release_yml.contains("prerelease: ${{ contains(github.ref_name, '-') }}")
            && release_yml.contains("make_latest: ${{ contains(github.ref_name, '-')"),
        ".github/workflows/release.yml must mark hyphenated tags as prerelease without overriding Latest"
    );
    assert!(
        dockerfile.contains("FROM ubuntu:22.04")
            && root
                .join("tools/linux-build/build-in-container.sh")
                .is_file()
            && root
                .join("tools/linux-build/verify-glibc-ceiling.py")
                .is_file()
            && ci_yml.contains("tools/linux-build/build-in-container.sh ci")
            && ci_yml.contains("tools/linux-build/verify-glibc-ceiling.py --max 2.35")
            && probe_yml.contains("tools/linux-build/build-in-container.sh ci")
            && probe_yml.contains("tools/linux-build/verify-glibc-ceiling.py --max 2.35")
            && probe_yml.contains("./target/linux-compat/ci/clipboardx")
            && release_yml.contains("tools/linux-build/build-in-container.sh release")
            && release_yml.contains("tools/linux-build/verify-glibc-ceiling.py --max 2.35")
            && release_yml.contains("CBX_APPIMAGE_LD_GUARD=1")
            && release_yml.contains("CBX_HOST_LD_LIBRARY_PATH")
            && release_yml.contains("CBX_HOST_LD_LIBRARY_PATH_SET")
            && release_yml.contains("CBX_APPIMAGE_LIB_DIR")
            && release_yml.contains("libxkbcommon-x11-0")
            && release_yml.contains("libxkbcommon0")
            && release_yml.contains("libxcb1"),
        "Linux CI, Platform Probe, and Release workflows must build in ubuntu:22.04, enforce GLIBC <= 2.35, preserve pre-AppImage host LD_LIBRARY_PATH, and install host smoke runtime libs"
    );
    assert!(
        release_yml.contains("NSAutoFillRequiresTextContentTypeForOneTimeCodeOnMac"),
        "macOS Info.plist must disable speculative AutoFill helper spawning for search inputs"
    );
}

#[test]
fn counterexample_platform_gate_scanners_see_whitespace_split_cfg_and_inline_unsafe_blocks() {
    fn compact(raw: &str) -> String {
        raw.chars().filter(|c| !c.is_whitespace()).collect()
    }
    // A `target_os` branch hidden behind tabs or line breaks inside the attribute is matched
    // once whitespace is removed, exactly as the gate now does for every non-platform file.
    assert!(branches_on_target_os(&compact(
        "#[cfg(target_os\t=\t\"windows\")]"
    )));
    assert!(branches_on_target_os(&compact(
        "#[cfg(any(\n    unix,\n    target_os = \"macos\"\n))]"
    )));
    assert!(!branches_on_target_os(&compact("#[cfg(test)]")));

    // Inline `unsafe{` without a space and a block sharing a line with an `extern` type are
    // both unsafe blocks; `unsafe fn` / `unsafe extern` modifiers and identifiers are not.
    assert!(has_unsafe_block("let x = unsafe{raw()};"));
    assert!(has_unsafe_block(
        "let p: extern \"C\" fn() = unsafe { get() };"
    ));
    assert!(has_unsafe_block(
        "let v = Transferred(if f { Some(unsafe { *p }) } else { None });"
    ));
    assert!(!has_unsafe_block("unsafe fn f() {}"));
    assert!(!has_unsafe_block("pub unsafe extern \"C\" fn f() {}"));
    assert!(!has_unsafe_block("let x = unsafe_flag + 1;"));
    // String literals never reach the scanner: the gate strips them first.
    assert!(!has_unsafe_block(&strip_rust_comments_and_strings(
        "let s = \"unsafe {\";"
    )));
    assert!(has_unsafe_impl("unsafe impl Send for X {}"));
    assert!(has_unsafe_impl("unsafe impl<T> Trait for T<T> {}"));
    assert!(!has_unsafe_impl("impl X { unsafe fn f() {} }"));
}

/// OS APIs that evict live pages to the page file, swap, or compressor instead of freeing them.
/// Memory reclamation may only return already-freed allocator pages (`malloc_trim`,
/// `malloc_zone_pressure_relief`); live pages must stay resident.
const FORCED_EVICTION_APIS: &[&str] = &[
    concat!("Empty", "WorkingSet"),
    concat!("SetProcessWorkingSet", "Size"),
    concat!("MADV_", "PAGEOUT"),
    concat!("MADV_", "DONTNEED"),
    concat!("MADV_", "COLD"),
];

/// Returns the forced-eviction APIs referenced by already stripped production code.
fn forced_eviction_api_hits(stripped_prod: &str) -> Vec<&'static str> {
    FORCED_EVICTION_APIS
        .iter()
        .copied()
        .filter(|api| stripped_prod.contains(api))
        .collect()
}

#[test]
fn memory_release_never_forces_live_pages_to_disk() {
    let root = workspace_root();
    let mut files = Vec::new();
    collect_rs_files(&root.join("crates"), &mut files);
    let mut violations = Vec::new();
    for file in files {
        let rel = file.to_string_lossy().replace('\\', "/");
        if is_axioms_test_file(&file) || rel.contains("/tests/") || rel.ends_with("tests.rs") {
            continue;
        }
        let raw = fs::read_to_string(&file).unwrap_or_default();
        let hits = forced_eviction_api_hits(&strip_production_code(&raw));
        if !hits.is_empty() {
            violations.push(format!("{rel}: {hits:?}"));
        }
    }
    assert!(
        violations.is_empty(),
        "forced working-set eviction pushes live pages to disk; only release freed allocator pages:\n{}",
        violations.join("\n")
    );
}

#[test]
fn counterexample_forced_eviction_detector_flags_api_calls_and_ignores_comments() {
    let call = format!(
        "unsafe {{ let _ = K32{}(proc.0); }}",
        concat!("Empty", "WorkingSet")
    );
    assert_eq!(
        forced_eviction_api_hits(&strip_production_code(&call)),
        vec![concat!("Empty", "WorkingSet")]
    );
    let madvise = format!("madvise(addr, len, LINUX_{});", concat!("MADV_", "PAGEOUT"));
    assert_eq!(
        forced_eviction_api_hits(&strip_production_code(&madvise)),
        vec![concat!("MADV_", "PAGEOUT")]
    );
    let comment_only = format!(
        "// historical note: {}\nfn f() {{}}",
        concat!("MADV_", "DONTNEED")
    );
    assert!(forced_eviction_api_hits(&strip_production_code(&comment_only)).is_empty());
    let test_only = format!(
        "#[cfg(test)]\nmod tests {{ fn f() {{ let _ = {}; }} }}",
        concat!("MADV_", "COLD")
    );
    assert!(forced_eviction_api_hits(&strip_production_code(&test_only)).is_empty());
    assert!(forced_eviction_api_hits(&strip_production_code("malloc_trim(0);")).is_empty());
}

fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let mut parts = raw.trim().trim_start_matches('v').splitn(3, '.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.split(['-', '+']).next()?.parse().ok()?;
    Some((major, minor, patch))
}

fn workspace_package_version(root: &Path) -> Option<(u64, u64, u64)> {
    let cargo = fs::read_to_string(root.join("Cargo.toml")).ok()?;
    let section = cargo.split("[workspace.package]").nth(1)?;
    let line = section
        .lines()
        .find(|l| l.trim_start().starts_with("version"))?;
    parse_semver_triple(line.split('"').nth(1)?)
}

/// Returns the version of the first released CHANGELOG section mentioning `marker`.
fn first_changelog_version_mentioning(changelog: &str, marker: &str) -> Option<(u64, u64, u64)> {
    let mut current = None;
    let mut found = None;
    for line in changelog.lines() {
        if let Some(rest) = line.strip_prefix("## [") {
            current = rest.split(']').next().and_then(parse_semver_triple);
        } else if line.contains(marker)
            && let Some(version) = current
        {
            found = Some(found.map_or(version, |f: (u64, u64, u64)| f.min(version)));
        }
    }
    found
}

/// The Linux tarball carries a `clipboardx-daemon` copy for exactly one release so v0.8.24
/// tarball installs can update; the release after that must drop it.
#[test]
fn tarball_daemon_compat_copy_ships_in_one_release_only() {
    const LAST_DUAL_BINARY_VERSION: (u64, u64, u64) = (0, 8, 24);
    const CHANGELOG_MARKER: &str = "`clipboardx-daemon` 过渡副本";
    let root = workspace_root();
    let release =
        fs::read_to_string(root.join(".github/workflows/release.yml")).unwrap_or_default();
    let ships_copy = release.contains("target/release/clipboardx-daemon");
    if !ships_copy {
        return;
    }
    let Some(version) = workspace_package_version(&root) else {
        panic!("workspace package version must parse as MAJOR.MINOR.PATCH");
    };
    if version <= LAST_DUAL_BINARY_VERSION {
        return;
    }
    let changelog = fs::read_to_string(root.join("CHANGELOG.md")).unwrap_or_default();
    match first_changelog_version_mentioning(&changelog, CHANGELOG_MARKER) {
        None => panic!(
            "the release shipping the tarball `clipboardx-daemon` copy must say so in its CHANGELOG section (mention {CHANGELOG_MARKER})"
        ),
        Some(transition) => assert!(
            version <= transition,
            "v{}.{}.{} already shipped the tarball `clipboardx-daemon` transition copy; remove it from release.yml",
            transition.0,
            transition.1,
            transition.2
        ),
    }
}

#[test]
fn changelog_transition_lookup_and_version_parsing() {
    assert_eq!(parse_semver_triple("0.8.24"), Some((0, 8, 24)));
    assert_eq!(parse_semver_triple("v0.9.0-rc.1"), Some((0, 9, 0)));
    assert_eq!(parse_semver_triple("0.9"), None);
    let log = "## [v0.9.1] - x\n- copy gone\n## [v0.9.0] - x\n- ships `clipboardx-daemon` 过渡副本\n## [v0.8.24] - x\n";
    assert_eq!(
        first_changelog_version_mentioning(log, "`clipboardx-daemon` 过渡副本"),
        Some((0, 9, 0))
    );
    assert_eq!(first_changelog_version_mentioning(log, "absent"), None);
}
