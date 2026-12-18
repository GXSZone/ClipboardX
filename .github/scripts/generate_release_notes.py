#!/usr/bin/env python3
"""Generate GitHub Release notes and signed-manifest summary notes.

Priority:
1. Extract the matching version section (e.g. `## [v0.3.2]`) from CHANGELOG.md.
2. Fallback to categorized `git log` entries between the previous `v*` tag and the current tag.
"""

from __future__ import annotations

import pathlib
import re
import subprocess
import sys


def run_git(*args: str) -> str:
    res = subprocess.run(
        ["git", *args],
        check=False,
        capture_output=True,
        text=True,
        encoding="utf-8",
    )
    return res.stdout.strip() if res.returncode == 0 else ""


def find_previous_tag(current_tag: str) -> str:
    tags = [t.strip() for t in run_git("tag", "--list", "v*", "--sort=-v:refname").splitlines() if t.strip()]
    if current_tag in tags:
        idx = tags.index(current_tag)
        if idx + 1 < len(tags):
            return tags[idx + 1]
    return run_git("describe", "--tags", "--abbrev=0", f"{current_tag}^")


def extract_from_changelog(changelog_path: pathlib.Path, current_tag: str) -> str:
    if not changelog_path.is_file():
        return ""

    text = changelog_path.read_text(encoding="utf-8")
    ver_no_v = current_tag.lstrip("vV")
    heading_re = re.compile(
        rf"^##\s+\[?v?{re.escape(ver_no_v)}\]?(?:\s|$)",
        re.IGNORECASE | re.MULTILINE,
    )
    match = heading_re.search(text)
    if not match:
        return ""

    after = text[match.end() :]
    next_heading = re.search(r"^##\s+", after, re.MULTILINE)
    section = after[: next_heading.start()] if next_heading else after
    # Skip the remainder of the heading line (e.g. " - 2026-12-03").
    lines = section.splitlines()
    if lines:
        lines = lines[1:]
    return "\n".join(lines).strip()


def generate_from_git_log(prev_tag: str, current_tag: str) -> str:
    rev_range = f"{prev_tag}..{current_tag}" if prev_tag else current_tag
    raw = run_git("log", "--no-merges", "--pretty=format:%h\t%s", rev_range)
    if not raw:
        return ""

    buckets: list[tuple[str, list[str]]] = [
        ("### ✨ 新功能 / Features", []),
        ("### 🐛 问题修复 / Bug Fixes", []),
        ("### ⚡ 性能优化 / Performance", []),
        ("### ♻️ 优化与重构 / Improvements", []),
        ("### 📝 文档 / Documentation", []),
        ("### 🔧 其他变更 / Other Changes", []),
    ]
    prefix_map = {
        "feat": 0,
        "fix": 1,
        "perf": 2,
        "refactor": 3,
        "style": 3,
        "chore": 3,
        "build": 3,
        "ci": 3,
        "test": 3,
        "docs": 4,
    }

    conv_re = re.compile(r"^([a-zA-Z]+)(?:\(([^)]+)\))?!?:\s*(.+)$")
    for line in raw.splitlines():
        if "\t" not in line:
            continue
        short_hash, subject = line.split("\t", 1)
        subject = subject.strip()
        if not subject:
            continue

        m = conv_re.match(subject)
        if m:
            kind = m.group(1).lower()
            scope = m.group(2)
            desc = m.group(3).strip()
            idx = prefix_map.get(kind, 5)
            formatted = f"- **{scope}**: {desc} ({short_hash})" if scope else f"- {desc} ({short_hash})"
        else:
            idx = 5
            formatted = f"- {subject} ({short_hash})"
        buckets[idx][1].append(formatted)

    parts: list[str] = []
    for title, items in buckets:
        if items:
            parts.append(title)
            parts.extend(items)
            parts.append("")
    return "\n".join(parts).strip()


MAX_MANIFEST_NOTES_BYTES = 16_384


def _trim_markdown_section(section: str, max_bytes: int) -> str:
    kept: list[str] = []
    used_bytes = 0
    prev_blank = False
    for raw_line in section.splitlines():
        line = raw_line.rstrip()
        stripped = line.strip()
        if stripped.startswith("**Full Changelog**") or stripped.startswith("Full Changelog:"):
            continue
        if not stripped:
            if not kept or prev_blank:
                continue
            prev_blank = True
            kept.append("")
            used_bytes += 1
            continue
        prev_blank = False
        encoded_len = len(line.encode("utf-8")) + 1
        if used_bytes + encoded_len > max_bytes:
            break
        kept.append(line)
        used_bytes += encoded_len
    while kept and not kept[-1].strip():
        kept.pop()
    return "\n".join(kept)


def build_manifest_summary(body: str, current_tag: str) -> str:
    """Build structured bilingual Markdown for the signed update manifest.

    Preserves summary blockquotes (`>`), category headings (`###`), inline
    Markdown (`**bold**`, `` `code` ``), and horizontal bilingual dividers (`---`)
    so the in-app release notes viewer renders full structured typography while
    staying within a bounded byte budget.
    """
    raw_sections = [s.strip() for s in re.split(r"(?m)^\s*---\s*$", body) if s.strip()]
    if not raw_sections:
        return f"ClipboardX {current_tag} release"

    per_section_budget = max(2048, (MAX_MANIFEST_NOTES_BYTES - 16 * len(raw_sections)) // len(raw_sections))
    cleaned_sections = [
        trimmed
        for s in raw_sections
        if (trimmed := _trim_markdown_section(s, per_section_budget))
    ]
    if cleaned_sections:
        return "\n\n---\n\n".join(cleaned_sections)
    return f"ClipboardX {current_tag} release"


def main() -> int:
    if len(sys.argv) < 5:
        print(
            "usage: generate_release_notes.py <tag> <owner/repo> <release_notes_out> <manifest_notes_out>",
            file=sys.stderr,
        )
        return 1

    current_tag = sys.argv[1].strip()
    repo = sys.argv[2].strip()
    release_out = pathlib.Path(sys.argv[3])
    manifest_out = pathlib.Path(sys.argv[4])

    prev_tag = find_previous_tag(current_tag)
    body = extract_from_changelog(pathlib.Path("CHANGELOG.md"), current_tag)
    if not body:
        body = generate_from_git_log(prev_tag, current_tag)
    if not body:
        body = f"ClipboardX {current_tag} release."

    full_notes = body
    if prev_tag:
        full_notes += f"\n\n**Full Changelog**: https://github.com/{repo}/compare/{prev_tag}...{current_tag}"

    release_out.write_text(full_notes + "\n", encoding="utf-8")
    manifest_out.write_text(build_manifest_summary(body, current_tag) + "\n", encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
