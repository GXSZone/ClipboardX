#!/usr/bin/env python3
"""Read-only structural metrics for ClipboardX refactor guardrails.

Mirrors the production-code semantics used by the architecture axiom suite:
  * production files exclude `tests/` directories and `*_tests.rs`, `tests.rs`,
    `test_hooks.rs` files;
  * every item annotated with a test-only `#[cfg(test)]` attribute is blanked
    (scope-aware brace tracking), so production code declared after an inline
    test module is still counted while test-only items are excluded.

Output is deterministic JSON plus a short human summary on stderr when --summary
is passed. Nothing in the repository is modified.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from pathlib import Path

THRESHOLDS = (1500, 1450, 1400, 1300, 1200, 1000, 800)
LONG_FUNCTION_MIN_LINES = 200
TEST_FILE_RE = re.compile(r'(_tests|test_hooks|tests)\.rs$')
CFG_TEST_RE = re.compile(r'^\s*#\[cfg\(test\)\]')
FN_DECL_RE = re.compile(r'^\s*(pub(\([^)]*\))?\s+)?(const\s+)?(async\s+)?(unsafe\s+)?fn\s+([A-Za-z0-9_]+)')
PUB_FN_RE = re.compile(r'^\s*pub(\([^)]*\))? (async )?fn ')
PUB_STRUCT_RE = re.compile(r'^\s*pub struct ')
PUB_ENUM_RE = re.compile(r'^\s*pub enum ')
PUB_TRAIT_RE = re.compile(r'^\s*pub trait ')
LOCK_RE = re.compile(r'\.lock\(\)')
REFCELL_RE = re.compile(r'RefCell<|RefCell::new|borrow_mut\(')
GLOB_REEXPORT_RE = re.compile(r'^\s*pub use .*\*;')
STRING_PAYLOAD_RE = re.compile(r'^\s*[A-Z][A-Za-z0-9_]*\(String\),?\s*(//.*)?$')
TEST_ATTR_RE = re.compile(r'^\s*#\[test\]')


def crate_of(rel: str) -> str:
    parts = rel.split('/')
    if len(parts) > 2 and parts[0] == 'crates' and parts[1] == 'platform':
        return parts[2]
    return parts[1] if len(parts) > 1 else '?'


def is_test_path(rel: str) -> bool:
    if '/tests/' in '/' + rel:
        return True
    return bool(TEST_FILE_RE.search(rel.rsplit('/', 1)[-1]))


def strip_test_only_items(lines: list[str]) -> list[str]:
    """Blanks items annotated with a test-only `#[cfg(test)]` attribute."""
    out = list(lines)
    i = 0
    n = len(lines)
    while i < n:
        if not CFG_TEST_RE.match(lines[i]):
            i += 1
            continue
        start = i
        j = i + 1
        while j < n and re.match(r'^\s*#\[', lines[j]):
            j += 1
        if j >= n:
            break
        first = lines[j]
        if re.search(r';\s*(//.*)?$', first):
            end = j
        else:
            depth = 0
            opened = False
            k = j
            while k < n:
                line = lines[k]
                opens = line.count('{')
                closes = line.count('}')
                depth += opens - closes
                if opens > 0:
                    opened = True
                if opened and depth <= 0:
                    break
                k += 1
            end = min(k, n - 1)
        for idx in range(start, end + 1):
            out[idx] = ''
        i = end + 1
    return out


def production_region(lines: list[str]) -> list[str]:
    return strip_test_only_items(lines)


def long_functions(rel: str, lines: list[str]) -> list[dict]:
    found: list[dict] = []
    depth = 0
    pending: dict | None = None
    stack: list[dict] = []
    for idx, line in enumerate(lines):
        if FN_DECL_RE.match(line):
            pending = {'base': depth, 'line': idx, 'name': FN_DECL_RE.match(line).group(6)}
        opens = line.count('{')
        closes = line.count('}')
        if pending is not None and opens > 0:
            stack.append(pending)
            pending = None
        depth += opens - closes
        for k in range(len(stack) - 1, -1, -1):
            if depth <= stack[k]['base']:
                length = idx - stack[k]['line'] + 1
                if length >= LONG_FUNCTION_MIN_LINES:
                    found.append({'lines': length, 'file': rel, 'fn': stack[k]['name']})
                stack.pop(k)
    return found


def collect(root: Path) -> dict:
    crates_dir = root / 'crates'
    files: list[dict] = []
    for path in sorted(crates_dir.rglob('*.rs')):
        if 'target' in path.parts:
            continue
        rel = path.relative_to(root).as_posix()
        text = path.read_text(encoding='utf-8', errors='replace')
        lines = text.splitlines()
        files.append({'rel': rel, 'lines': len(lines), 'is_test': is_test_path(rel), 'crate': crate_of(rel), 'raw_lines': lines})

    totals = {
        'rs_files': len(files),
        'rs_lines': sum(f['lines'] for f in files),
        'prod_files': sum(1 for f in files if not f['is_test']),
        'prod_lines': sum(f['lines'] for f in files if not f['is_test']),
        'test_files': sum(1 for f in files if f['is_test']),
        'test_lines': sum(f['lines'] for f in files if f['is_test']),
        'tests_attr_total': sum(sum(1 for l in f['raw_lines'] if TEST_ATTR_RE.match(l)) for f in files),
    }

    prod = [f for f in files if not f['is_test']]
    prod_region = {f['rel']: production_region(f['raw_lines']) for f in prod}

    def region_count(pattern: re.Pattern[str]) -> int:
        return sum(sum(1 for l in prod_region[f['rel']] if pattern.search(l)) for f in prod)

    def region_contains(needle: str) -> int:
        return sum(sum(1 for l in prod_region[f['rel']] if needle in l) for f in prod)

    surface = {
        'pub_fn_prod_region': region_count(PUB_FN_RE),
        'pub_struct_prod_region': region_count(PUB_STRUCT_RE),
        'pub_enum_prod_region': region_count(PUB_ENUM_RE),
        'pub_trait_prod_region': region_count(PUB_TRAIT_RE),
        'let_underscore_prod_region': region_contains('let _ = '),
        'ok_semicolon_prod_region': region_contains('.ok();'),
        'unwrap_or_default_prod_region': region_contains('.unwrap_or_default()'),
        'lock_prod_region': region_count(LOCK_RE),
        'refcell_prod_region': region_count(REFCELL_RE),
        'rc_app_runtime_prod_region': region_contains('Rc<AppRuntime>'),
    }

    per_crate: dict[str, dict] = {}
    for f in files:
        entry = per_crate.setdefault(f['crate'], {'files': 0, 'lines': 0, 'prod_pub_fn': 0, 'prod_let_underscore': 0})
        entry['files'] += 1
        entry['lines'] += f['lines']
        if not f['is_test']:
            region = prod_region[f['rel']]
            entry['prod_pub_fn'] += sum(1 for l in region if PUB_FN_RE.search(l))
            entry['prod_let_underscore'] += sum(1 for l in region if 'let _ = ' in l)

    thresholds = {str(t): sum(1 for f in prod if f['lines'] >= t) for t in THRESHOLDS}
    files_at_or_above_1300 = sorted(({'lines': f['lines'], 'file': f['rel']} for f in prod if f['lines'] >= 1300), key=lambda x: (-x['lines'], x['file']))

    swallow_files = []
    for f in prod:
        region = prod_region[f['rel']]
        let_count = sum(1 for l in region if 'let _ = ' in l)
        ok_count = sum(1 for l in region if '.ok();' in l)
        if let_count or ok_count:
            swallow_files.append({'file': f['rel'], 'let_underscore': let_count, 'ok_semicolon': ok_count})
    swallow_files.sort(key=lambda x: (-x['let_underscore'], -x['ok_semicolon'], x['file']))

    glob_reexports: dict[str, int] = {}
    for rel in ('crates/cbx-model/src/lib.rs', 'crates/cbx-shell-fsm/src/lib.rs', 'crates/platform/cbx-platform-shared/src/lib.rs'):
        p = root / rel
        if p.is_file():
            glob_reexports[rel] = sum(1 for l in p.read_text(encoding='utf-8', errors='replace').splitlines() if GLOB_REEXPORT_RE.match(l))

    error_file = root / 'crates/cbx-model/src/error.rs'
    string_payload_variants: list[str] = []
    if error_file.is_file():
        for l in error_file.read_text(encoding='utf-8', errors='replace').splitlines():
            m = STRING_PAYLOAD_RE.match(l)
            if m:
                string_payload_variants.append(m.group(0).strip().rstrip(',').strip())

    long_fns: list[dict] = []
    for f in files:
        long_fns.extend(long_functions(f['rel'], f['raw_lines']))
    long_fns.sort(key=lambda x: (-x['lines'], x['file'], x['fn']))

    max_prod = max((f['lines'] for f in prod), default=0)
    return {
        'schema': 2,
        'root': root.as_posix(),
        'totals': totals,
        'thresholds_prod_files': thresholds,
        'max_prod_file_lines': max_prod,
        'surface_prod_region': surface,
        'per_crate': dict(sorted(per_crate.items())),
        'files_at_or_above_1300': files_at_or_above_1300,
        'swallow_files': swallow_files,
        'glob_reexports': glob_reexports,
        'error_string_payload_variants': string_payload_variants,
        'long_functions_ge_200': long_fns,
    }


def summarize(data: dict) -> str:
    t = data['totals']
    s = data['surface_prod_region']
    lines = [
        f"rs_files={t['rs_files']} rs_lines={t['rs_lines']} prod_files={t['prod_files']} prod_lines={t['prod_lines']} test_files={t['test_files']} test_lines={t['test_lines']} tests_attr={t['tests_attr_total']}",
        'thresholds=' + json.dumps(data['thresholds_prod_files']),
        'surface=' + json.dumps(s),
        'glob_reexports=' + json.dumps(data['glob_reexports']) + f" error_string_variants={len(data['error_string_payload_variants'])}",
        f"long_functions_ge_200={len(data['long_functions_ge_200'])} files_ge_1300={len(data['files_at_or_above_1300'])} swallow_files={len(data['swallow_files'])}",
    ]
    return '\n'.join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('--root', default='.', help='repository root containing crates/')
    parser.add_argument('--json-out', help='write JSON report to this path (or - for stdout)')
    parser.add_argument('--summary', action='store_true', help='print a short human summary to stderr')
    args = parser.parse_args(argv)
    root = Path(args.root).resolve()
    if not (root / 'crates').is_dir():
        parser.error(f'not a ClipboardX root (missing crates/): {root}')
    data = collect(root)
    payload = json.dumps(data, ensure_ascii=False, indent=2, sort_keys=True)
    if args.json_out == '-':
        sys.stdout.write(payload + '\n')
    elif args.json_out:
        Path(args.json_out).write_text(payload + '\n', encoding='utf-8')
    if args.summary:
        sys.stderr.write(summarize(data) + '\n')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())