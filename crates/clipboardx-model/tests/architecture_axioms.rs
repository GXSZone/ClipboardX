use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const EXPECTED_WORKSPACE_MEMBERS: &[&str] = &[
    "crates/clipboardx-model",
    "crates/clipboardx-storage",
    "crates/clipboardx-core",
    "crates/clipboardx-platform-shared",
    "crates/clipboardx-platform-win",
    "crates/clipboardx-platform-macos",
    "crates/clipboardx-platform-linux",
    "crates/clipboardx-platform",
    "crates/clipboardx-ocr",
    "crates/clipboardx-updater",
    "crates/clipboardx-app",
];

const ALLOWED_UNSAFE_PREFIXES: &[&str] = &[
    "crates/clipboardx-platform-win/",
    "crates/clipboardx-platform-macos/",
    "crates/clipboardx-platform-linux/",
];

const PURE_SAFE_CRATE_ROOTS: &[&str] = &[
    "crates/clipboardx-model/src/lib.rs",
    "crates/clipboardx-storage/src/lib.rs",
    "crates/clipboardx-core/src/lib.rs",
    "crates/clipboardx-platform-shared/src/lib.rs",
    "crates/clipboardx-platform/src/lib.rs",
    "crates/clipboardx-ocr/src/lib.rs",
    "crates/clipboardx-updater/src/lib.rs",
    "crates/clipboardx-app/src/main.rs",
];

const PLATFORM_OS_CRATES: &[&str] = &[
    "clipboardx-platform-win",
    "clipboardx-platform-macos",
    "clipboardx-platform-linux",
];

const APP_TARGET_OS_WHITELIST_FILES: &[&str] = &["crates/clipboardx-app/src/shell/policy.rs"];

/// Zero-exemption production `#[allow(clippy::*)]` ratchet across all 11 workspace crates.
/// Ratchet invariant: no files, no clippy lints, and no count increases are ever allowed.
const LEGACY_CLIPPY_ALLOW_RATCHET: &[(&str, &str, usize)] = &[];

/// Default hard line-count ceiling for production Rust source files (`crates/*/src/**/*.rs`).
const MAX_SOURCE_FILE_LINES: usize = 2_500;

/// Zero-exemption monolithic source file line-count ratchet across all 11 workspace crates.
/// Every production `.rs` file must remain strictly `<= MAX_SOURCE_FILE_LINES` with zero waivers.
const LEGACY_MONOLITH_LINE_RATCHET: &[(&str, usize)] = &[];

const REQUIRED_GOVERNANCE_AND_SUBSYSTEM_DOCS: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "LESSONS.md",
    "docs/code-standards.md",
    "docs/contributors.md",
    "docs/subsystems/README.md",
    "docs/subsystems/platform-isolation.md",
];

const FORBIDDEN_PRODUCTION_LINTS: &[&str] = &[
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::panic",
    "clippy::todo",
    "clippy::unimplemented",
    "clippy::dbg_macro",
    "clippy::all",
    "warnings",
];

const REQUIRED_BRAND_ASSETS: &[&str] = &[
    "assets/brand/app_icon.svg",
    "assets/brand/app_icon_256.png",
    "assets/brand/app_icon_1024.png",
    "assets/brand/clipboardx.ico",
    "assets/brand/tray_icon_64.png",
    "assets/brand/capsule_mark_light.svg",
    "assets/brand/capsule_mark_light_128.png",
    "assets/brand/capsule_mark_night.svg",
    "assets/brand/capsule_mark_night_128.png",
];

fn workspace_root() -> Result<PathBuf, Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .ok_or("failed to resolve workspace root from CARGO_MANIFEST_DIR")?;
    Ok(root.to_path_buf())
}

fn rel_posix(root: &Path, path: &Path) -> Result<String, Box<dyn std::error::Error>> {
    let rel = path.strip_prefix(root)?;
    let mut parts = Vec::new();
    for comp in rel.components() {
        parts.push(comp.as_os_str().to_string_lossy().into_owned());
    }
    Ok(parts.join("/"))
}

fn collect_files_recursive(dir: &Path, out: &mut Vec<PathBuf>) -> TestResult {
    if !dir.is_dir() {
        return Ok(());
    }
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(dir)? {
        entries.push(entry?.path());
    }
    entries.sort();
    for path in entries {
        if path.is_dir() {
            collect_files_recursive(&path, out)?;
        } else if path.is_file() {
            out.push(path);
        }
    }
    Ok(())
}

fn collect_crate_src_rs_files(root: &Path) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    let crates_dir = root.join("crates");
    let mut rs_files = Vec::new();
    let mut crate_dirs: Vec<PathBuf> = Vec::new();
    for entry in fs::read_dir(&crates_dir)? {
        let p = entry?.path();
        if p.is_dir() {
            crate_dirs.push(p);
        }
    }
    crate_dirs.sort();
    for crate_dir in crate_dirs {
        let src_dir = crate_dir.join("src");
        let mut files = Vec::new();
        collect_files_recursive(&src_dir, &mut files)?;
        for f in files {
            if f.extension().and_then(|e| e.to_str()) == Some("rs") {
                rs_files.push(f);
            }
        }
    }
    Ok(rs_files)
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

fn parse_workspace_members(toml_src: &str) -> Vec<String> {
    let mut in_workspace = false;
    let mut collecting_members = false;
    let mut raw_array = String::new();

    for raw_line in toml_src.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_workspace = line == "[workspace]";
            collecting_members = false;
            continue;
        }
        if !in_workspace {
            continue;
        }
        if !collecting_members
            && let Some(rest) = line.strip_prefix("members")
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            collecting_members = true;
            raw_array.push_str(after_eq.trim());
            if raw_array.contains(']') {
                break;
            }
        } else if collecting_members {
            raw_array.push(' ');
            raw_array.push_str(line);
            if line.contains(']') {
                break;
            }
        }
    }

    let mut members = Vec::new();
    let mut chars = raw_array.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            let mut item = String::new();
            for inner in chars.by_ref() {
                if inner == '"' {
                    break;
                }
                item.push(inner);
            }
            if !item.is_empty() {
                members.push(item);
            }
        }
    }
    members
}

#[derive(Debug, Default)]
struct ParsedCrateManifest {
    name: String,
    inherits_workspace_lints: bool,
    internal_deps: BTreeSet<String>,
    unconditional_internal_deps: BTreeSet<String>,
}

fn is_dependency_section(section: &str) -> bool {
    section == "dependencies"
        || section == "dev-dependencies"
        || section == "build-dependencies"
        || (section.starts_with("target.")
            && (section.ends_with(".dependencies")
                || section.ends_with(".dev-dependencies")
                || section.ends_with(".build-dependencies")))
}

fn is_unconditional_dependency_section(section: &str) -> bool {
    section == "dependencies" || section == "dev-dependencies" || section == "build-dependencies"
}

fn parse_crate_manifest(toml_src: &str) -> ParsedCrateManifest {
    let mut out = ParsedCrateManifest::default();
    let mut section = String::new();

    for raw_line in toml_src.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_owned();
            // Handle sub-table syntax like `[dependencies.clipboardx-model]`
            for prefix in ["dependencies.", "dev-dependencies.", "build-dependencies."] {
                if let Some(dep_name) = section.strip_prefix(prefix) {
                    let dep_name = dep_name.trim_matches('"').trim();
                    if dep_name.starts_with("clipboardx-") {
                        out.internal_deps.insert(dep_name.to_owned());
                        out.unconditional_internal_deps.insert(dep_name.to_owned());
                    }
                }
            }
            continue;
        }

        if section == "package"
            && let Some(rest) = line.strip_prefix("name")
            && let Some(val) = rest.trim_start().strip_prefix('=')
        {
            out.name = val.trim().trim_matches('"').to_owned();
            continue;
        }

        if section == "lints"
            && let Some(rest) = line.strip_prefix("workspace")
            && let Some(val) = rest.trim_start().strip_prefix('=')
            && val.trim() == "true"
        {
            out.inherits_workspace_lints = true;
            continue;
        }

        if is_dependency_section(&section)
            && let Some((lhs, _rhs)) = line.split_once('=')
        {
            let key = lhs.trim();
            let dep_name = key.split('.').next().unwrap_or("").trim().trim_matches('"');
            if dep_name.starts_with("clipboardx-") {
                out.internal_deps.insert(dep_name.to_owned());
                if is_unconditional_dependency_section(&section) {
                    out.unconditional_internal_deps.insert(dep_name.to_owned());
                }
            }
        }
    }

    out
}

fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Strips comments and string/byte/char literals from Rust source while preserving line breaks
/// so reported line numbers match the original file verbatim.
fn strip_rust_comments_and_literals(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        // Line comment `// ...`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < len && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }

        // Nested block comment `/* ... */`
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < len && depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
            }
            continue;
        }

        // Raw string literal: r"...", r#"..."#, br#"..."#, cr#"..."#
        let prev_is_ident = i > 0 && is_ident_char(bytes[i - 1]);
        if !prev_is_ident {
            let raw_prefix_len = if bytes[i] == b'r' {
                Some(1usize)
            } else if i + 1 < len && (bytes[i] == b'b' || bytes[i] == b'c') && bytes[i + 1] == b'r'
            {
                Some(2usize)
            } else {
                None
            };

            if let Some(plen) = raw_prefix_len {
                let mut j = i + plen;
                let mut hashes = 0usize;
                while j < len && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < len && bytes[j] == b'"' {
                    for _ in i..=j {
                        out.push(' ');
                    }
                    i = j + 1;
                    while i < len {
                        if bytes[i] == b'"' {
                            let mut k = i + 1;
                            let mut matched = 0usize;
                            while matched < hashes && k < len && bytes[k] == b'#' {
                                matched += 1;
                                k += 1;
                            }
                            if matched == hashes {
                                for _ in i..k {
                                    out.push(' ');
                                }
                                i = k;
                                break;
                            }
                        }
                        if bytes[i] == b'\n' {
                            out.push('\n');
                        } else {
                            out.push(' ');
                        }
                        i += 1;
                    }
                    continue;
                }
            }

            // Byte/C string literal: b"...", c"..."
            if i + 1 < len && (bytes[i] == b'b' || bytes[i] == b'c') && bytes[i + 1] == b'"' {
                out.push(' ');
                out.push(' ');
                i += 2;
                while i < len {
                    if bytes[i] == b'\\' && i + 1 < len {
                        out.push(' ');
                        out.push(if bytes[i + 1] == b'\n' { '\n' } else { ' ' });
                        i += 2;
                    } else if bytes[i] == b'"' {
                        out.push(' ');
                        i += 1;
                        break;
                    } else {
                        out.push(if bytes[i] == b'\n' { '\n' } else { ' ' });
                        i += 1;
                    }
                }
                continue;
            }
        }

        // Standard string literal `"..."`
        if bytes[i] == b'"' {
            out.push(' ');
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    out.push(' ');
                    out.push(if bytes[i + 1] == b'\n' { '\n' } else { ' ' });
                    i += 2;
                } else if bytes[i] == b'"' {
                    out.push(' ');
                    i += 1;
                    break;
                } else {
                    out.push(if bytes[i] == b'\n' { '\n' } else { ' ' });
                    i += 1;
                }
            }
            continue;
        }

        // Character literal `'x'` / `'\n'` / `'\u{...}'` (distinct from lifetimes `'a` / `'_`).
        if bytes[i] == b'\''
            && let Some(end_idx) = match_char_literal_end(bytes, i)
        {
            for _ in i..end_idx {
                out.push(' ');
            }
            i = end_idx;
            continue;
        }

        let ch = src[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn match_char_literal_end(bytes: &[u8], start: usize) -> Option<usize> {
    let len = bytes.len();
    if start + 2 >= len || bytes[start] != b'\'' {
        return None;
    }
    if bytes[start + 1] == b'\\' {
        let mut j = start + 2;
        while j < len && j <= start + 14 {
            if bytes[j] == b'\n' {
                return None;
            }
            if bytes[j] == b'\'' {
                return Some(j + 1);
            }
            j += 1;
        }
        None
    } else {
        let rest = std::str::from_utf8(&bytes[start + 1..]).ok()?;
        let ch = rest.chars().next()?;
        if ch == '\n' || ch == '\'' {
            return None;
        }
        let close = start + 1 + ch.len_utf8();
        if close < len && bytes[close] == b'\'' {
            Some(close + 1)
        } else {
            None
        }
    }
}

/// Masks out any `#[cfg(test)]` guarded module or item (preserving line breaks)
/// so production-only invariants ignore inline unit tests while still checking
/// any production code that follows.
fn mask_cfg_test_items(stripped: &str) -> String {
    let bytes = stripped.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0;

    while i < len {
        if bytes[i] == b'#'
            && i + 1 < len
            && bytes[i + 1] == b'['
            && let Some(attr_end) = find_matching_bracket(bytes, i + 1)
        {
            let attr_inner = &stripped[i + 2..attr_end];
            if is_cfg_test_attr(attr_inner) {
                let item_end = skip_cfg_test_item_end(bytes, attr_end + 1);
                for &b in &bytes[i..item_end] {
                    out.push(if b == b'\n' { '\n' } else { ' ' });
                }
                i = item_end;
                continue;
            }
        }

        let ch = stripped[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn find_matching_bracket(bytes: &[u8], open_idx: usize) -> Option<usize> {
    if bytes.get(open_idx) != Some(&b'[') {
        return None;
    }
    let mut depth = 0usize;
    for (idx, &b) in bytes.iter().enumerate().skip(open_idx) {
        match b {
            b'[' => depth += 1,
            b']' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_cfg_test_attr(attr_inner: &str) -> bool {
    let compact: String = attr_inner.chars().filter(|c| !c.is_whitespace()).collect();
    compact == "cfg(test)"
}

fn skip_cfg_test_item_end(bytes: &[u8], start: usize) -> usize {
    let len = bytes.len();
    let mut i = start;
    let mut brace_depth = 0usize;
    let mut seen_brace = false;

    while i < len {
        match bytes[i] {
            b'{' => {
                brace_depth += 1;
                seen_brace = true;
            }
            b'}' if brace_depth > 0 => {
                brace_depth -= 1;
                if brace_depth == 0 && seen_brace {
                    return i + 1;
                }
            }
            b';' if brace_depth == 0 => {
                return i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    len
}

fn line_contains_ident_token(line: &str, target: &str) -> bool {
    let mut token = String::new();
    for ch in line.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            token.push(ch);
        } else {
            if token == target {
                return true;
            }
            token.clear();
        }
    }
    token == target
}

fn find_ident_token_lines(stripped: &str, target: &str) -> Vec<usize> {
    stripped
        .lines()
        .enumerate()
        .filter_map(|(idx, line)| line_contains_ident_token(line, target).then_some(idx + 1))
        .collect()
}

fn find_unsafe_keyword_lines(stripped: &str) -> Vec<usize> {
    find_ident_token_lines(stripped, "unsafe")
}

fn is_allowed_unsafe_path(rel: &str) -> bool {
    ALLOWED_UNSAFE_PREFIXES
        .iter()
        .any(|prefix| rel.starts_with(prefix))
}

fn has_crate_forbid_unsafe_code(stripped: &str) -> bool {
    let compact: String = stripped.chars().filter(|c| !c.is_whitespace()).collect();
    compact.contains("#![forbid(unsafe_code)]")
}

fn is_allowed_windows_subsystem_attr(raw_line: &str) -> bool {
    let without_line_comment = raw_line.split("//").next().unwrap_or("");
    let compact: String = without_line_comment
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    compact.starts_with("#![cfg_attr(")
        && compact.contains("target_os=\"windows\"")
        && compact.ends_with(",windows_subsystem=\"windows\")]")
}

fn toml_line_contains_word_ci(line: &str, target: &str) -> bool {
    let mut token = String::new();
    for ch in line.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' || ch == '-' {
            token.push(ch.to_ascii_lowercase());
        } else {
            if token == target {
                return true;
            }
            token.clear();
        }
    }
    token == target
}

fn find_allow_attributes(code: &str) -> Vec<(usize, bool, String)> {
    let bytes = code.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut line_no = 1usize;
    let mut i = 0;

    while i < len {
        if bytes[i] == b'\n' {
            line_no += 1;
            i += 1;
            continue;
        }
        if bytes[i] == b'#' {
            let (is_inner, bracket_idx) =
                if i + 2 < len && bytes[i + 1] == b'!' && bytes[i + 2] == b'[' {
                    (true, Some(i + 2))
                } else if i + 1 < len && bytes[i + 1] == b'[' {
                    (false, Some(i + 1))
                } else {
                    (false, None)
                };

            if let Some(bidx) = bracket_idx
                && let Some(end_idx) = find_matching_bracket(bytes, bidx)
            {
                let inner = &code[bidx + 1..end_idx];
                let compact: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
                if let Some(rest) = compact.strip_prefix("allow(")
                    && let Some(lints_str) = rest.strip_suffix(')')
                {
                    for lint in lints_str.split(',').filter(|s| !s.is_empty()) {
                        out.push((line_no, is_inner, lint.to_owned()));
                    }
                }
                line_no += bytes[i..=end_idx].iter().filter(|&&b| b == b'\n').count();
                i = end_idx + 1;
                continue;
            }
        }
        i += 1;
    }

    out
}

#[test]
fn axiom_eleven_crate_dag_dependencies_and_workspace_lints() -> TestResult {
    let root = workspace_root()?;
    let root_toml = fs::read_to_string(root.join("Cargo.toml"))?;
    let actual_members = parse_workspace_members(&root_toml);
    let expected_members: Vec<String> = EXPECTED_WORKSPACE_MEMBERS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    assert_eq!(
        actual_members, expected_members,
        "workspace members must strictly match the 11-crate physically isolated hexagonal architecture"
    );

    let allowed_deps: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::from([
        ("clipboardx-model", BTreeSet::new()),
        ("clipboardx-storage", BTreeSet::from(["clipboardx-model"])),
        ("clipboardx-ocr", BTreeSet::from(["clipboardx-model"])),
        (
            "clipboardx-platform-shared",
            BTreeSet::from(["clipboardx-model"]),
        ),
        (
            "clipboardx-platform-win",
            BTreeSet::from(["clipboardx-model", "clipboardx-platform-shared"]),
        ),
        (
            "clipboardx-platform-macos",
            BTreeSet::from(["clipboardx-model", "clipboardx-platform-shared"]),
        ),
        (
            "clipboardx-platform-linux",
            BTreeSet::from(["clipboardx-model", "clipboardx-platform-shared"]),
        ),
        (
            "clipboardx-platform",
            BTreeSet::from([
                "clipboardx-model",
                "clipboardx-platform-shared",
                "clipboardx-platform-win",
                "clipboardx-platform-macos",
                "clipboardx-platform-linux",
            ]),
        ),
        (
            "clipboardx-updater",
            BTreeSet::from(["clipboardx-model", "clipboardx-platform"]),
        ),
        (
            "clipboardx-core",
            BTreeSet::from(["clipboardx-model", "clipboardx-storage"]),
        ),
        (
            "clipboardx-app",
            BTreeSet::from([
                "clipboardx-model",
                "clipboardx-core",
                "clipboardx-storage",
                "clipboardx-platform",
                "clipboardx-ocr",
                "clipboardx-updater",
            ]),
        ),
    ]);

    let mut graph: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut violations = Vec::new();

    for member in EXPECTED_WORKSPACE_MEMBERS {
        let manifest_path = root.join(member).join("Cargo.toml");
        let manifest_src = fs::read_to_string(&manifest_path)?;
        let parsed = parse_crate_manifest(&manifest_src);

        assert!(
            !parsed.name.is_empty(),
            "missing package.name in {}",
            manifest_path.display()
        );
        if !parsed.inherits_workspace_lints {
            violations.push(format!(
                "{}: missing `[lints] workspace = true`",
                parsed.name
            ));
        }

        let Some(allowed) = allowed_deps.get(parsed.name.as_str()) else {
            violations.push(format!("unexpected crate in DAG: {}", parsed.name));
            continue;
        };

        for dep in &parsed.internal_deps {
            if dep == &parsed.name {
                violations.push(format!("{}: self-dependency detected", parsed.name));
            } else if !allowed.contains(dep.as_str()) {
                violations.push(format!(
                    "{}: forbidden internal dependency `{dep}` (allowed: {:?})",
                    parsed.name, allowed
                ));
            }
        }

        // `clipboardx-platform` must only link OS backend crates via target-gated sections.
        if parsed.name == "clipboardx-platform" {
            for os_crate in PLATFORM_OS_CRATES {
                if parsed.unconditional_internal_deps.contains(*os_crate) {
                    violations.push(format!(
                        "clipboardx-platform: `{os_crate}` must be linked only under `[target.'cfg(...)'.dependencies]`"
                    ));
                }
            }
        }

        graph.insert(parsed.name, parsed.internal_deps);
    }

    assert!(
        violations.is_empty(),
        "11-crate DAG architectural violations:\n{}",
        violations.join("\n")
    );

    // Verify strict acyclicity with Kahn's topological sort.
    let mut in_degree: BTreeMap<String, usize> =
        graph.keys().map(|k| (k.clone(), 0usize)).collect();
    let mut reverse_edges: BTreeMap<String, Vec<String>> =
        graph.keys().map(|k| (k.clone(), Vec::new())).collect();

    for (node, deps) in &graph {
        if let Some(deg) = in_degree.get_mut(node) {
            *deg = deps.len();
        }
        for dep in deps {
            if let Some(list) = reverse_edges.get_mut(dep) {
                list.push(node.clone());
            }
        }
    }

    let mut queue: VecDeque<String> = in_degree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut visited = 0usize;

    while let Some(node) = queue.pop_front() {
        visited += 1;
        if let Some(dependents) = reverse_edges.get(&node) {
            for dependent in dependents {
                if let Some(deg) = in_degree.get_mut(dependent) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        queue.push_back(dependent.clone());
                    }
                }
            }
        }
    }

    assert_eq!(
        visited,
        graph.len(),
        "cyclic dependency detected in workspace crate graph"
    );
    Ok(())
}

#[test]
fn axiom_unsafe_strictly_isolated_to_platform_os_crates() -> TestResult {
    let root = workspace_root()?;
    let mut violations = Vec::new();

    // All 8 non-OS crates must explicitly enforce `#![forbid(unsafe_code)]` at their crate root.
    for crate_root_rel in PURE_SAFE_CRATE_ROOTS {
        let full = root.join(crate_root_rel);
        if !full.is_file() {
            violations.push(format!("{crate_root_rel}: missing pure-safe crate root"));
            continue;
        }
        let src = fs::read_to_string(&full)?;
        let stripped = strip_rust_comments_and_literals(&src);
        if !has_crate_forbid_unsafe_code(&stripped) {
            violations.push(format!(
                "{crate_root_rel}: missing mandatory `#![forbid(unsafe_code)]` crate attribute"
            ));
        }
    }

    let rs_files = collect_crate_src_rs_files(&root)?;
    assert!(
        !rs_files.is_empty(),
        "expected Rust source files under crates/"
    );

    for path in rs_files {
        let rel = rel_posix(&root, &path)?;
        if is_allowed_unsafe_path(&rel) {
            continue;
        }
        let src = fs::read_to_string(&path)?;
        let stripped = strip_rust_comments_and_literals(&src);

        for line in find_unsafe_keyword_lines(&stripped) {
            violations.push(format!(
                "{rel}:{line}: forbidden `unsafe` token outside {ALLOWED_UNSAFE_PREFIXES:?}"
            ));
        }
        for (line, _is_inner, lint) in find_allow_attributes(&stripped) {
            if lint == "unsafe_code" {
                violations.push(format!(
                    "{rel}:{line}: forbidden `allow(unsafe_code)` outside {ALLOWED_UNSAFE_PREFIXES:?}"
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "unsafe isolation axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_no_clippy_lint_bypass_in_production_code() -> TestResult {
    let root = workspace_root()?;
    let rs_files = collect_crate_src_rs_files(&root)?;

    let ratchet_limits: BTreeMap<(&str, &str), usize> = LEGACY_CLIPPY_ALLOW_RATCHET
        .iter()
        .map(|&(file, lint, max_count)| ((file, lint), max_count))
        .collect();
    let mut ratchet_observed: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut violations = Vec::new();

    for path in rs_files {
        let rel = rel_posix(&root, &path)?;
        let src = fs::read_to_string(&path)?;
        let stripped = strip_rust_comments_and_literals(&src);
        let prod_only = mask_cfg_test_items(&stripped);

        for (line, is_inner, lint) in find_allow_attributes(&prod_only) {
            if FORBIDDEN_PRODUCTION_LINTS.contains(&lint.as_str()) {
                violations.push(format!(
                    "{rel}:{line}: forbidden lint bypass `allow({lint})`"
                ));
                continue;
            }
            if !lint.starts_with("clippy::") {
                continue;
            }
            if is_inner {
                violations.push(format!(
                    "{rel}:{line}: crate/module-wide `#![allow({lint})]` is forbidden in production code"
                ));
                continue;
            }

            let count = ratchet_observed
                .entry((rel.clone(), lint.clone()))
                .or_insert(0);
            *count += 1;

            match ratchet_limits.get(&(rel.as_str(), lint.as_str())) {
                Some(&limit) if *count <= limit => {}
                Some(&limit) => violations.push(format!(
                    "{rel}:{line}: `#[allow({lint})]` count ({count}) exceeds legacy ratchet limit ({limit})"
                )),
                None => violations.push(format!(
                    "{rel}:{line}: forbidden `#[allow({lint})]` in production code"
                )),
            }
        }
    }

    for &(file, lint, limit) in LEGACY_CLIPPY_ALLOW_RATCHET {
        let observed = ratchet_observed
            .get(&(file.to_owned(), lint.to_owned()))
            .copied()
            .unwrap_or(0);
        if observed < limit {
            violations.push(format!(
                "{file}: stale legacy ratchet for `#[allow({lint})]` (observed {observed} < limit {limit}); tighten or remove it from LEGACY_CLIPPY_ALLOW_RATCHET"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "production clippy lint bypass axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_brand_asset_ssot_integrity() -> TestResult {
    let root = workspace_root()?;

    let mut missing_or_invalid = Vec::new();
    for rel in REQUIRED_BRAND_ASSETS {
        let full = root.join(rel);
        if !full.is_file() {
            missing_or_invalid.push(format!("{rel}: missing required brand asset"));
            continue;
        }
        let bytes = fs::read(&full)?;
        if bytes.is_empty() {
            missing_or_invalid.push(format!("{rel}: asset file is empty"));
            continue;
        }

        if rel.ends_with(".png") {
            const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
            if !bytes.starts_with(PNG_MAGIC) {
                missing_or_invalid.push(format!("{rel}: invalid PNG signature"));
            }
        } else if rel.ends_with(".ico") {
            if bytes.len() < 4 || bytes[0..4] != [0x00, 0x00, 0x01, 0x00] {
                missing_or_invalid.push(format!("{rel}: invalid ICO header"));
            }
        } else if rel.ends_with(".svg") {
            let text = String::from_utf8_lossy(&bytes);
            if !text.contains("<svg") {
                missing_or_invalid.push(format!("{rel}: invalid SVG content (missing `<svg`)"));
            }
        }
    }

    assert!(
        missing_or_invalid.is_empty(),
        "brand asset SSOT integrity failed:\n{}",
        missing_or_invalid.join("\n")
    );

    let icons_dir = root.join("assets").join("icons");
    assert!(
        icons_dir.is_dir(),
        "expected assets/icons directory to exist"
    );
    let mut icon_files = Vec::new();
    collect_files_recursive(&icons_dir, &mut icon_files)?;

    let mut deprecated_found = Vec::new();
    for file in icon_files {
        let name = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if name.starts_with("brand_") && name.ends_with(".svg") {
            deprecated_found.push(rel_posix(&root, &file)?);
        }
    }

    assert!(
        deprecated_found.is_empty(),
        "deprecated brand assets must not exist under assets/icons/: {:?}",
        deprecated_found
    );
    Ok(())
}

#[test]
fn axiom_no_legacy_platform_ffi_or_diagnostics() -> TestResult {
    let root = workspace_root()?;
    let legacy_ffi = root.join("crates/clipboardx-platform/src/ffi");
    let legacy_diagnostics = root.join("crates/clipboardx-platform/src/diagnostics.rs");

    assert!(
        !legacy_ffi.exists(),
        "legacy monolith directory `crates/clipboardx-platform/src/ffi` must not exist"
    );
    assert!(
        !legacy_diagnostics.exists(),
        "legacy `crates/clipboardx-platform/src/diagnostics.rs` must not exist (superseded by `clipboardx-model::capabilities`)"
    );
    Ok(())
}

#[test]
fn axiom_no_enigo_dependency_in_workspace() -> TestResult {
    let root = workspace_root()?;
    let mut manifests = vec![root.join("Cargo.toml")];
    for member in EXPECTED_WORKSPACE_MEMBERS {
        manifests.push(root.join(member).join("Cargo.toml"));
    }

    let mut violations = Vec::new();
    for manifest_path in manifests {
        let rel = rel_posix(&root, &manifest_path)?;
        let content = fs::read_to_string(&manifest_path)?;
        for (idx, raw_line) in content.lines().enumerate() {
            let line = strip_toml_comment(raw_line);
            if toml_line_contains_word_ci(line, "enigo") {
                violations.push(format!(
                    "{rel}:{}: forbidden `enigo` dependency reference",
                    idx + 1
                ));
            }
        }
    }

    assert!(
        violations.is_empty(),
        "zero-enigo axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_linux_tray_uses_ksni_without_gtk_appindicator() -> TestResult {
    let root = workspace_root()?;
    let root_manifest_path = root.join("Cargo.toml");
    let platform_manifest_path = root.join("crates/clipboardx-platform/Cargo.toml");

    let root_manifest = fs::read_to_string(&root_manifest_path)?;
    let platform_manifest = fs::read_to_string(&platform_manifest_path)?;

    let mut root_tray_decl = None;
    for raw_line in root_manifest.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.starts_with("tray-icon") && line.contains('=') {
            root_tray_decl = Some(line.to_owned());
            break;
        }
    }
    let root_tray_line = root_tray_decl
        .ok_or("root Cargo.toml must declare `tray-icon` in [workspace.dependencies]")?;
    assert!(
        root_tray_line.contains("default-features = false"),
        "root Cargo.toml must disable default `libappindicator` GTK feature on `tray-icon`: {root_tray_line}"
    );

    for (rel, content) in [
        ("Cargo.toml", root_manifest.as_str()),
        (
            "crates/clipboardx-platform/Cargo.toml",
            platform_manifest.as_str(),
        ),
    ] {
        for (idx, raw_line) in content.lines().enumerate() {
            let line = strip_toml_comment(raw_line);
            for forbidden in ["libappindicator", "muda-gtk3", "muda-gtk4"] {
                assert!(
                    !toml_line_contains_word_ci(line, forbidden),
                    "{rel}:{}: forbidden GTK tray feature `{forbidden}` (GPUI does not initialize GTK; Linux must use `ksni`)",
                    idx + 1
                );
            }
        }
    }

    let mut current_section = String::new();
    let mut linux_has_ksni = false;
    for raw_line in platform_manifest.lines() {
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            current_section = line[1..line.len() - 1].trim().to_owned();
            continue;
        }
        if current_section.contains("target_os = \"linux\"")
            && current_section.ends_with(".dependencies")
            && line.starts_with("tray-icon")
            && line.contains("\"ksni\"")
        {
            linux_has_ksni = true;
        }
    }
    assert!(
        linux_has_ksni,
        "crates/clipboardx-platform/Cargo.toml must enable `tray-icon` feature `ksni` under Linux target dependencies"
    );

    Ok(())
}

#[test]
fn axiom_no_process_docs_superpowers_directory() -> TestResult {
    let root = workspace_root()?;
    let superpowers_dir = root.join("docs/superpowers");
    assert!(
        !superpowers_dir.exists(),
        "process AI document directory `docs/superpowers` must not exist in the repository"
    );
    Ok(())
}

#[test]
fn axiom_no_macos_update_module_in_app() -> TestResult {
    let root = workspace_root()?;
    let legacy_macos_update = root.join("crates/clipboardx-app/src/macos_update.rs");
    assert!(
        !legacy_macos_update.exists(),
        "legacy `crates/clipboardx-app/src/macos_update.rs` must not exist (updater lifecycle belongs in `clipboardx-updater`)"
    );
    Ok(())
}

#[test]
fn axiom_no_target_os_leak_in_app() -> TestResult {
    let root = workspace_root()?;
    let app_src_dir = root.join("crates/clipboardx-app/src");
    let mut files = Vec::new();
    collect_files_recursive(&app_src_dir, &mut files)?;

    let mut violations = Vec::new();
    for path in files {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let rel = rel_posix(&root, &path)?;
        if APP_TARGET_OS_WHITELIST_FILES.contains(&rel.as_str()) {
            continue;
        }

        let src = fs::read_to_string(&path)?;
        let stripped = strip_rust_comments_and_literals(&src);
        let raw_lines: Vec<&str> = src.lines().collect();
        let stripped_lines: Vec<&str> = stripped.lines().collect();

        let mut seen_windows_subsystem_attr = false;
        let mut seen_fn_main = false;

        for (idx, stripped_line) in stripped_lines.iter().enumerate() {
            let line_no = idx + 1;
            if rel == "crates/clipboardx-app/src/main.rs"
                && stripped_line.contains("fn main")
                && line_contains_ident_token(stripped_line, "main")
            {
                seen_fn_main = true;
            }
            if !line_contains_ident_token(stripped_line, "target_os") {
                continue;
            }

            let raw_line = raw_lines.get(idx).copied().unwrap_or_default();
            if rel == "crates/clipboardx-app/src/main.rs"
                && !seen_fn_main
                && !seen_windows_subsystem_attr
                && is_allowed_windows_subsystem_attr(raw_line)
            {
                seen_windows_subsystem_attr = true;
                continue;
            }

            violations.push(format!(
                "{rel}:{line_no}: forbidden `target_os` conditional compilation outside whitelist ({APP_TARGET_OS_WHITELIST_FILES:?} or crate-top windows_subsystem attr)"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "clipboardx-app zero-target_os axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_no_target_os_leak_in_storage() -> TestResult {
    let root = workspace_root()?;
    let storage_src_dir = root.join("crates/clipboardx-storage/src");
    let mut files = Vec::new();
    collect_files_recursive(&storage_src_dir, &mut files)?;

    let mut violations = Vec::new();
    for path in files {
        if path.extension().and_then(|e| e.to_str()) != Some("rs") {
            continue;
        }
        let rel = rel_posix(&root, &path)?;
        let src = fs::read_to_string(&path)?;
        let stripped = strip_rust_comments_and_literals(&src);
        for line_no in find_ident_token_lines(&stripped, "target_os") {
            violations.push(format!(
                "{rel}:{line_no}: forbidden `target_os` conditional compilation in clipboardx-storage (use capability-driven `SecretStorePolicy` or POSIX `cfg(unix)` file permissions only)"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "clipboardx-storage zero-target_os axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_no_new_monolithic_source_files() -> TestResult {
    let root = workspace_root()?;
    let rs_files = collect_crate_src_rs_files(&root)?;
    assert!(
        !rs_files.is_empty(),
        "expected Rust source files under crates/"
    );

    let mut ratchet_limits: BTreeMap<&str, usize> = BTreeMap::new();
    let mut violations = Vec::new();

    for &(file, limit) in LEGACY_MONOLITH_LINE_RATCHET {
        if ratchet_limits.insert(file, limit).is_some() {
            violations.push(format!(
                "{file}: duplicate entry in LEGACY_MONOLITH_LINE_RATCHET"
            ));
        }
        if limit <= MAX_SOURCE_FILE_LINES {
            violations.push(format!(
                "{file}: ratchet limit ({limit}) is <= MAX_SOURCE_FILE_LINES ({MAX_SOURCE_FILE_LINES}); remove it from LEGACY_MONOLITH_LINE_RATCHET"
            ));
        }
    }

    let mut observed_files = BTreeSet::new();
    for path in rs_files {
        let rel = rel_posix(&root, &path)?;
        let src = fs::read_to_string(&path)?;
        let line_count = src.lines().count();
        observed_files.insert(rel.clone());

        match ratchet_limits.get(rel.as_str()).copied() {
            Some(limit) => {
                if line_count > limit {
                    violations.push(format!(
                        "{rel}: line count ({line_count}) exceeds legacy monolith ratchet limit ({limit})"
                    ));
                } else if line_count <= MAX_SOURCE_FILE_LINES {
                    violations.push(format!(
                        "{rel}: line count ({line_count}) is now <= MAX_SOURCE_FILE_LINES ({MAX_SOURCE_FILE_LINES}); remove it from LEGACY_MONOLITH_LINE_RATCHET"
                    ));
                }
            }
            None => {
                if line_count > MAX_SOURCE_FILE_LINES {
                    violations.push(format!(
                        "{rel}: line count ({line_count}) exceeds MAX_SOURCE_FILE_LINES ({MAX_SOURCE_FILE_LINES}); split into focused modules"
                    ));
                }
            }
        }
    }

    for &(file, _) in LEGACY_MONOLITH_LINE_RATCHET {
        if !observed_files.contains(file) {
            violations.push(format!(
                "{file}: listed in LEGACY_MONOLITH_LINE_RATCHET but file no longer exists; remove stale entry"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "monolithic source file line-count ratchet axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn axiom_governance_and_subsystem_docs_present() -> TestResult {
    let root = workspace_root()?;
    let mut violations = Vec::new();

    for rel in REQUIRED_GOVERNANCE_AND_SUBSYSTEM_DOCS {
        let full = root.join(rel);
        if !full.is_file() {
            violations.push(format!(
                "{rel}: missing required governance or subsystem doc"
            ));
            continue;
        }
        let content = fs::read_to_string(&full)?;
        if content.trim().is_empty() {
            violations.push(format!(
                "{rel}: required governance or subsystem doc must not be empty"
            ));
        }
    }

    let superpowers_dir = root.join("docs/superpowers");
    if superpowers_dir.exists() {
        violations.push(
            "docs/superpowers: process AI document directory must not exist in the repository"
                .to_owned(),
        );
    }

    assert!(
        violations.is_empty(),
        "governance and subsystem documentation axiom violated:\n{}",
        violations.join("\n")
    );
    Ok(())
}

/// Detects `.chunks_exact(<integer literal>)` calls that fail Rust 1.100's
/// `clippy::chunks_exact_to_as_chunks` lint on CI even when older local toolchains pass.
fn find_constant_chunks_exact_lines(stripped_src: &str) -> Vec<usize> {
    let bytes = stripped_src.as_bytes();
    let needle = b"chunks_exact";
    let mut lines = Vec::new();
    let mut line_no = 1usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'\n' {
            line_no += 1;
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(needle) {
            let prev_ok = i == 0 || !is_ident_char(bytes[i - 1]);
            let after_ident = i + needle.len();
            let next_ok = after_ident >= bytes.len() || !is_ident_char(bytes[after_ident]);
            if prev_ok && next_ok {
                let mut j = after_ident;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'(' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let arg_start = j;
                    while j < bytes.len() && (bytes[j].is_ascii_digit() || bytes[j] == b'_') {
                        j += 1;
                    }
                    let has_digits =
                        j > arg_start && bytes[arg_start..j].iter().any(u8::is_ascii_digit);
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if has_digits && j < bytes.len() && bytes[j] == b')' {
                        lines.push(line_no);
                    }
                }
            }
            i = after_ident;
            continue;
        }
        i += 1;
    }

    lines
}

#[test]
fn axiom_no_constant_chunks_exact_in_workspace() -> TestResult {
    let root = workspace_root()?;
    let rs_files = collect_crate_src_rs_files(&root)?;
    let mut violations = Vec::new();

    for path in rs_files {
        let rel = rel_posix(&root, &path)?;
        let src = fs::read_to_string(&path)?;
        let stripped = strip_rust_comments_and_literals(&src);
        for line in find_constant_chunks_exact_lines(&stripped) {
            violations.push(format!(
                "{rel}:{line}: use `as_chunks::<N>()` instead of `chunks_exact(N)` (Rust 1.100 Clippy gate)"
            ));
        }
    }

    assert!(
        violations.is_empty(),
        "constant `chunks_exact(N)` detected (banned to keep Rust 1.100 CI green):\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn lexer_strips_comments_strings_and_cfg_test_accurately() {
    let sample = r##"
// unsafe { comment_only() }
/* nested /* unsafe { block() } */ still comment */
pub fn clean<'a>(s: &'a str) -> &'a str {
    let msg = "unsafe #[allow(clippy::unwrap_used)] target_os";
    let raw = r#"unsafe { raw_string }"#;
    let ch = '\'';
    let _ = (msg, raw, ch);
    s
}

#[cfg(test)]
mod tests {
    #[allow(clippy::unwrap_used)]
    fn test_only() {
        let _ = Some(1).unwrap();
    }
}
"##;
    let stripped = strip_rust_comments_and_literals(sample);
    assert!(
        find_unsafe_keyword_lines(&stripped).is_empty(),
        "comments and strings must not trigger unsafe detection"
    );
    assert!(
        find_ident_token_lines(&stripped, "target_os").is_empty(),
        "comments and strings must not trigger target_os detection"
    );
    let prod = mask_cfg_test_items(&stripped);
    assert!(
        find_allow_attributes(&prod).is_empty(),
        "#[cfg(test)] module must be excluded from production allow scan"
    );

    assert!(is_allowed_windows_subsystem_attr(
        r#"#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]"#
    ));
    assert!(is_allowed_windows_subsystem_attr(
        r#"#![cfg_attr(all(not(test), target_os = "windows"), windows_subsystem = "windows")]"#
    ));
    assert!(!is_allowed_windows_subsystem_attr(
        r#"#[cfg(target_os = "macos")]"#
    ));

    let bad = r#"
pub fn bad_fn() {
    #[allow(
        clippy::unwrap_used
    )]
    let _ = unsafe { 1usize };
}
"#;
    let bad_stripped = strip_rust_comments_and_literals(bad);
    assert_eq!(find_unsafe_keyword_lines(&bad_stripped), vec![6]);
    let bad_allows = find_allow_attributes(&mask_cfg_test_items(&bad_stripped));
    assert_eq!(
        bad_allows,
        vec![(3, false, "clippy::unwrap_used".to_owned())]
    );
}
