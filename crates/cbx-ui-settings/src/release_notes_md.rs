//! Localized structured Markdown changelog parser and inline span tokenizer shared by the
//! About summary card and full-island release notes reader.

use std::ops::Range;

use cbx_domain::Locale;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseSectionTone {
    FeatureBlue,
    PerfGreen,
    FixPurple,
    NeutralSlate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReleaseBulletKind {
    Bullet,
    Ordered(u16),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReleaseNoteItem {
    pub(super) indent_level: u8,
    pub(super) bullet: ReleaseBulletKind,
    pub(super) text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ReleaseNotesSection {
    pub(super) title: String,
    pub(super) tone: ReleaseSectionTone,
    pub(super) items: Vec<ReleaseNoteItem>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedReleaseNotes {
    pub(super) summary_quote: Option<String>,
    pub(super) sections: Vec<ReleaseNotesSection>,
}

impl ParsedReleaseNotes {
    pub(super) fn total_items(&self) -> usize {
        self.sections.iter().map(|sec| sec.items.len()).sum()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InlineSpanKind {
    Bold,
    LeadIn,
    Code,
    Link,
    IssueRef,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct InlineMarkdown {
    pub(super) plain: String,
    pub(super) spans: Vec<(Range<usize>, InlineSpanKind)>,
}

fn classify_section_heading(title: &str) -> ReleaseSectionTone {
    let lower = title.to_ascii_lowercase();
    if title.contains('🙏')
        || title.contains("致谢")
        || lower.contains("thank")
        || lower.contains("credit")
    {
        ReleaseSectionTone::NeutralSlate
    } else if title.contains('⚡')
        || title.contains('🔋')
        || title.contains('🔐')
        || title.contains('🛡')
        || title.contains("性能")
        || title.contains("瘦身")
        || title.contains("架构")
        || title.contains("优化")
        || title.contains("安全")
        || title.contains("隐私")
        || lower.contains("perf")
        || lower.contains("leaner")
        || lower.contains("arch")
        || lower.contains("sec")
        || lower.contains("hardening")
    {
        ReleaseSectionTone::PerfGreen
    } else if title.contains('🐛')
        || title.contains("修复")
        || title.contains("问题")
        || lower.contains("fix")
        || lower.contains("bug")
    {
        ReleaseSectionTone::FixPurple
    } else if title.contains('✨')
        || title.contains('🎨')
        || title.contains('🧭')
        || title.contains('🧩')
        || title.contains("新增")
        || title.contains("特性")
        || title.contains("升级")
        || title.contains("设计")
        || title.contains("入口")
        || lower.contains("feat")
        || lower.contains("new")
        || lower.contains("highlight")
        || lower.contains("design")
    {
        ReleaseSectionTone::FeatureBlue
    } else {
        ReleaseSectionTone::NeutralSlate
    }
}

/// Filters bilingual release notes (`---` divided or legacy blank-line divided) to match `locale`
/// while preserving single-language notes verbatim.
pub(super) fn select_localized_markdown(raw: &str, locale: Locale) -> String {
    let normalized = raw.replace("\r\n", "\n");
    let blocks = split_by_horizontal_rules(&normalized);
    if blocks.len() >= 2
        && let Some(selected) = pick_blocks_for_locale(&blocks, locale)
    {
        return selected;
    }

    // Backwards compatibility for legacy manifests that concatenated Chinese and English bullet
    // lists with a blank line (`\n\n`) and no `---` divider.
    if !normalized.contains("\n#") && !normalized.trim_start().starts_with('#') {
        let paragraphs: Vec<String> = normalized
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(ToOwned::to_owned)
            .collect();
        if paragraphs.len() >= 2
            && let Some(selected) = pick_blocks_for_locale(&paragraphs, locale)
        {
            return selected;
        }
    }

    normalized
}

fn split_by_horizontal_rules(text: &str) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut in_fence = false;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            current.push(line);
            continue;
        }
        if !in_fence && is_horizontal_rule(trimmed) {
            let chunk = current.join("\n").trim().to_owned();
            if !chunk.is_empty() {
                blocks.push(chunk);
            }
            current.clear();
        } else {
            current.push(line);
        }
    }
    let tail = current.join("\n").trim().to_owned();
    if !tail.is_empty() {
        blocks.push(tail);
    }
    blocks
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    if trimmed.len() < 3 {
        return false;
    }
    let mut chars = trimmed.chars().filter(|c| !c.is_whitespace());
    let Some(first) = chars.next() else {
        return false;
    };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut count = 1usize;
    for ch in chars {
        if ch != first {
            return false;
        }
        count += 1;
    }
    count >= 3
}

fn is_cjk_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0x3000..=0x303F | 0xFF00..=0xFFEF
    )
}

fn classify_block_is_chinese(block: &str) -> bool {
    let mut cjk = 0usize;
    let mut latin = 0usize;
    for ch in block.chars() {
        if is_cjk_char(ch) {
            cjk += 1;
        } else if ch.is_ascii_alphabetic() {
            latin += 1;
        }
    }
    cjk >= 4 && cjk * 5 >= latin
}

fn pick_blocks_for_locale(blocks: &[String], locale: Locale) -> Option<String> {
    let flags: Vec<bool> = blocks
        .iter()
        .map(|b| classify_block_is_chinese(b))
        .collect();
    let has_zh = flags.iter().any(|&f| f);
    let has_en = flags.iter().any(|&f| !f);
    if !has_zh || !has_en {
        return None;
    }
    let want_zh = locale == Locale::ZhCn;
    let chosen: Vec<&str> = blocks
        .iter()
        .zip(flags)
        .filter_map(|(b, is_zh)| (is_zh == want_zh).then_some(b.as_str()))
        .collect();
    if chosen.is_empty() {
        None
    } else {
        Some(chosen.join("\n\n"))
    }
}

/// Parses raw GitHub Release / signed-manifest Markdown into a localized structured document
/// containing an optional lead blockquote and tone-classified sections.
pub(super) fn parse_release_notes(raw: &str, locale: Locale) -> ParsedReleaseNotes {
    let localized = select_localized_markdown(raw, locale);
    let default_title = cbx_runtime::t!("settings.about.release_notes_default_title").into_owned();
    let mut quote_lines: Vec<String> = Vec::new();
    let mut sections: Vec<ReleaseNotesSection> = Vec::new();
    let mut in_fence = false;

    for raw_line in localized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence
            || trimmed.is_empty()
            || is_horizontal_rule(trimmed)
            || trimmed.starts_with("**Full Changelog**")
            || trimmed.starts_with("Full Changelog:")
        {
            continue;
        }

        if let Some(quote_rest) = trimmed.strip_prefix('>') {
            let cleaned_quote = quote_rest.trim();
            if !cleaned_quote.is_empty() {
                quote_lines.push(cleaned_quote.to_owned());
            }
            continue;
        }

        if let Some(heading_rest) = trimmed.strip_prefix('#') {
            let heading = clean_section_heading(heading_rest);
            if !heading.is_empty() {
                let tone = classify_section_heading(&heading);
                sections.push(ReleaseNotesSection {
                    title: heading,
                    tone,
                    items: Vec::new(),
                });
            }
            continue;
        }

        let leading_spaces = raw_line
            .chars()
            .take_while(|c| matches!(c, ' ' | '\t'))
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum::<usize>();
        let indent_level = u8::from(leading_spaces >= 2);

        let (bullet, content) = parse_list_prefix(trimmed);
        let content = content.trim();
        if content.is_empty() {
            continue;
        }

        let item = ReleaseNoteItem {
            indent_level,
            bullet,
            text: content.to_owned(),
        };
        if let Some(last) = sections.last_mut() {
            last.items.push(item);
        } else {
            sections.push(ReleaseNotesSection {
                title: default_title.clone(),
                tone: ReleaseSectionTone::FeatureBlue,
                items: vec![item],
            });
        }
    }

    sections.retain(|sec| !sec.items.is_empty());
    let summary_quote = (!quote_lines.is_empty()).then(|| quote_lines.join(" "));

    if sections.is_empty() && summary_quote.is_none() {
        sections.push(ReleaseNotesSection {
            title: default_title,
            tone: ReleaseSectionTone::FeatureBlue,
            items: vec![ReleaseNoteItem {
                indent_level: 0,
                bullet: ReleaseBulletKind::Bullet,
                text: cbx_runtime::t!("settings.about.release_notes_fallback_item").into_owned(),
            }],
        });
    }

    ParsedReleaseNotes {
        summary_quote,
        sections,
    }
}

fn clean_section_heading(heading_rest: &str) -> String {
    let mut heading = heading_rest
        .trim_start_matches('#')
        .trim()
        .replace("**", "")
        .replace('`', "");
    for suffix in ["(English)", "（English）", "(中文)", "（中文）"] {
        if let Some(stripped) = heading.strip_suffix(suffix) {
            heading = stripped.trim_end().to_owned();
        }
    }
    heading
}

fn parse_list_prefix(trimmed: &str) -> (ReleaseBulletKind, &str) {
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
        .or_else(|| trimmed.strip_prefix("•"))
    {
        return (ReleaseBulletKind::Bullet, rest);
    }

    let digit_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();
    if (1..=3).contains(&digit_len)
        && let Some(after_digits) = trimmed.get(digit_len..)
        && let Some(rest) = after_digits
            .strip_prefix(". ")
            .or_else(|| after_digits.strip_prefix(") "))
        && let Ok(num) = trimmed[..digit_len].parse::<u16>()
        && num > 0
    {
        return (ReleaseBulletKind::Ordered(num), rest);
    }

    (ReleaseBulletKind::Bullet, trimmed)
}

/// Parses inline Markdown (`**bold**`, `` `code` ``, `[label](url)`, `#123` references, and
/// fallback `Lead-in:` prefixes when no explicit bold spans exist) into flat plain text and
/// strictly monotonic, non-overlapping UTF-8 byte highlight spans.
pub(super) fn parse_inline_markdown(raw: &str, auto_lead_in: bool) -> InlineMarkdown {
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut plain = String::with_capacity(len);
    let mut spans: Vec<(Range<usize>, InlineSpanKind)> = Vec::new();
    let mut has_explicit_bold = false;
    let mut i = 0usize;

    while i < len {
        // 1. Inline code span: `...`
        if bytes[i] == b'`'
            && let Some(rel_end) = raw[i + 1..].find('`')
            && rel_end > 0
        {
            let inner = &raw[i + 1..i + 1 + rel_end];
            let start = plain.len();
            plain.push_str(inner);
            let end = plain.len();
            spans.push((start..end, InlineSpanKind::Code));
            i += rel_end + 2;
            continue;
        }

        // 2. Bold span: **...** (also gracefully supports nested `code` inside bold)
        if raw[i..].starts_with("**")
            && let Some(rel_end) = raw[i + 2..].find("**")
            && rel_end > 0
        {
            let inner = &raw[i + 2..i + 2 + rel_end];
            push_bold_with_nested_code(inner, &mut plain, &mut spans);
            has_explicit_bold = true;
            i += rel_end + 4;
            continue;
        }

        // 3. Markdown link: [label](https://...)
        if bytes[i] == b'['
            && let Some((label, consumed)) = parse_markdown_link(&raw[i..])
        {
            let start = plain.len();
            plain.push_str(label);
            let end = plain.len();
            if end > start {
                spans.push((start..end, InlineSpanKind::Link));
            }
            i += consumed;
            continue;
        }

        // 4. GitHub Issue / PR reference: #57
        if bytes[i] == b'#'
            && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric())
            && let Some(digit_len) = parse_issue_number_digits(&raw[i + 1..])
        {
            let start = plain.len();
            plain.push_str(&raw[i..i + 1 + digit_len]);
            let end = plain.len();
            spans.push((start..end, InlineSpanKind::IssueRef));
            i += 1 + digit_len;
            continue;
        }

        let Some(ch) = raw[i..].chars().next() else {
            break;
        };
        plain.push(ch);
        i += ch.len_utf8();
    }

    if auto_lead_in && !has_explicit_bold {
        apply_fallback_lead_in(&plain, &mut spans);
    }

    InlineMarkdown { plain, spans }
}

fn push_bold_with_nested_code(
    inner: &str,
    plain: &mut String,
    spans: &mut Vec<(Range<usize>, InlineSpanKind)>,
) {
    let mut cursor = 0usize;
    let bytes = inner.as_bytes();
    while cursor < inner.len() {
        if bytes[cursor] == b'`'
            && let Some(rel_end) = inner[cursor + 1..].find('`')
            && rel_end > 0
        {
            let code = &inner[cursor + 1..cursor + 1 + rel_end];
            let start = plain.len();
            plain.push_str(code);
            let end = plain.len();
            spans.push((start..end, InlineSpanKind::Code));
            cursor += rel_end + 2;
            continue;
        }
        let next_tick = inner[cursor..]
            .find('`')
            .map(|off| cursor + off)
            .unwrap_or(inner.len());
        let segment = if next_tick == cursor {
            let end = cursor + 1;
            &inner[cursor..end]
        } else {
            &inner[cursor..next_tick]
        };
        if !segment.is_empty() {
            let start = plain.len();
            plain.push_str(segment);
            let end = plain.len();
            spans.push((start..end, InlineSpanKind::Bold));
            cursor += segment.len();
        } else {
            break;
        }
    }
}

fn parse_markdown_link(slice: &str) -> Option<(&str, usize)> {
    let close_bracket = slice.find("](")?;
    if close_bracket <= 1 {
        return None;
    }
    let label = &slice[1..close_bracket];
    if label.contains('\n') || label.contains('[') {
        return None;
    }
    let url_start = close_bracket + 2;
    let close_paren_rel = slice[url_start..].find(')')?;
    let url = slice[url_start..url_start + close_paren_rel].trim();
    if url.is_empty() || url.contains(char::is_whitespace) {
        return None;
    }
    Some((label, url_start + close_paren_rel + 1))
}

fn parse_issue_number_digits(after_hash: &str) -> Option<usize> {
    let digits = after_hash
        .bytes()
        .take_while(|b| b.is_ascii_digit())
        .count();
    if !(1..=6).contains(&digits) {
        return None;
    }
    let followed_by_alnum = after_hash
        .as_bytes()
        .get(digits)
        .is_some_and(u8::is_ascii_alphanumeric);
    (!followed_by_alnum).then_some(digits)
}

fn apply_fallback_lead_in(plain: &str, spans: &mut Vec<(Range<usize>, InlineSpanKind)>) {
    let lead_end = plain
        .find('：')
        .map(|idx| idx + '：'.len_utf8())
        .or_else(|| plain.find(": ").map(|idx| idx + 2));
    let Some(lead_end) = lead_end else {
        return;
    };
    if lead_end == 0 || lead_end >= plain.len() || plain[..lead_end].chars().count() > 36 {
        return;
    }
    let first_span_start = spans.first().map(|(r, _)| r.start).unwrap_or(plain.len());
    if lead_end <= first_span_start {
        spans.insert(0, (0..lead_end, InlineSpanKind::LeadIn));
    }
}

pub(super) fn clamp_markdown_preview(raw: &str, max_chars: usize) -> String {
    let parsed = parse_inline_markdown(raw, false);
    if parsed.plain.chars().count() <= max_chars {
        return raw.to_owned();
    }
    let mut out = String::new();
    for (idx, ch) in parsed.plain.chars().enumerate() {
        if idx >= max_chars.saturating_sub(1) {
            break;
        }
        out.push(ch);
    }
    let trimmed =
        out.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '，' | '、' | ','));
    format!("{trimmed}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilingual_release_notes_filter_strictly_by_active_locale() {
        let bilingual = "\
> 同步引擎 10× 瘦身版本，彻底消除重复 `Argon2id`。

### ⚡ 密码学与网络瘦身
- **零重复 `Argon2id` 密钥缓存**：复用受锁主密钥，解决 `#57` 延迟问题。

---

### ⚡ 10× Leaner E2EE Sync Engine (English)
> Eliminates redundant `Argon2id` derivations (#57).

- **Zero-Repeat `Argon2id` Cache**: Reuses locked keys cleanly.

**Full Changelog**: https://github.com/GXSZone/ClipboardX/compare/v0.8.15...v0.8.16
";
        let zh = parse_release_notes(bilingual, Locale::ZhCn);
        assert!(
            zh.summary_quote
                .as_deref()
                .is_some_and(|q| q.contains("同步引擎"))
        );
        assert_eq!(zh.sections.len(), 1);
        assert_eq!(zh.sections[0].title, "⚡ 密码学与网络瘦身");
        assert_eq!(zh.sections[0].tone, ReleaseSectionTone::PerfGreen);
        assert_eq!(zh.sections[0].items.len(), 1);
        assert!(!zh.sections[0].items[0].text.contains("Zero-Repeat"));

        let en = parse_release_notes(bilingual, Locale::EnUs);
        assert!(
            en.summary_quote
                .as_deref()
                .is_some_and(|q| q.contains("Eliminates redundant"))
        );
        assert_eq!(en.sections.len(), 1);
        assert_eq!(en.sections[0].title, "⚡ 10× Leaner E2EE Sync Engine");
        assert_eq!(en.sections[0].items.len(), 1);
        assert!(!en.sections[0].items[0].text.contains("零重复"));
    }

    #[test]
    fn counterexample_legacy_flat_bilingual_manifest_still_separates_languages_and_bolds_lead_in() {
        let legacy_manifest_notes = "\
• 零重复 Argon2id 密钥缓存：彻底消除 64 MiB 尖峰
• 轻量持久化缓存：稳态跳过重复目录探测

• Zero-Repeat Argon2id Cache: Eliminates 64 MiB spikes
• Persistent Cache Reuse: Skips redundant directory checks
";
        let zh = parse_release_notes(legacy_manifest_notes, Locale::ZhCn);
        assert_eq!(zh.total_items(), 2);
        assert!(zh.sections[0].items[0].text.contains("零重复"));

        let en = parse_release_notes(legacy_manifest_notes, Locale::EnUs);
        assert_eq!(en.total_items(), 2);
        assert!(en.sections[0].items[0].text.contains("Zero-Repeat"));

        let inline = parse_inline_markdown(&zh.sections[0].items[0].text, true);
        assert_eq!(
            inline.spans.first().map(|(_, k)| *k),
            Some(InlineSpanKind::LeadIn),
            "legacy plain bullet without `**` should highlight its lead-in title"
        );
    }

    #[test]
    fn inline_markdown_handles_nested_code_in_bold_links_and_issue_refs() {
        let sample = "**零重复 `Argon2id` 缓存**：见 [文档](https://example.com) 与 #57";
        let parsed = parse_inline_markdown(sample, true);
        assert_eq!(parsed.plain, "零重复 Argon2id 缓存：见 文档 与 #57");
        assert!(
            parsed
                .spans
                .iter()
                .any(|(r, k)| *k == InlineSpanKind::Code && &parsed.plain[r.clone()] == "Argon2id")
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|(r, k)| *k == InlineSpanKind::Link && &parsed.plain[r.clone()] == "文档")
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|(r, k)| *k == InlineSpanKind::IssueRef && &parsed.plain[r.clone()] == "#57")
        );
    }

    #[test]
    fn property_inline_markdown_spans_are_always_valid_monotonic_utf8_boundaries() {
        let tricky_inputs = [
            "",
            "```",
            "**unclosed bold with `code` and 中文🚀",
            "`unclosed code with **bold** and #1234567",
            "[broken](no space) [ok](https://example.com/a) #1 #42 foo#99",
            "**** `` []() **中文`内嵌`加粗**：补充说明（#55, #56）",
            "Title: plain colon with `inline` code",
        ];
        for raw in tricky_inputs {
            for auto_lead in [false, true] {
                let parsed = parse_inline_markdown(raw, auto_lead);
                let mut prev_end = 0usize;
                for (range, _) in &parsed.spans {
                    assert!(
                        range.start < range.end,
                        "empty or inverted span {range:?} for `{raw}`"
                    );
                    assert!(
                        range.end <= parsed.plain.len(),
                        "out-of-bounds span {range:?} > {} for `{raw}`",
                        parsed.plain.len()
                    );
                    assert!(
                        parsed.plain.is_char_boundary(range.start)
                            && parsed.plain.is_char_boundary(range.end),
                        "non-UTF8 boundary span {range:?} for `{raw}`"
                    );
                    assert!(
                        range.start >= prev_end,
                        "overlapping or unsorted spans ({prev_end} > {}) for `{raw}`",
                        range.start
                    );
                    prev_end = range.end;
                }
            }
        }
    }

    #[test]
    fn markdown_release_notes_parser_groups_headings_ordered_and_nested_items() {
        let md = "\
## ✨ 新增特性与 UI 升级
- 全新零描边四级色阶主题
  - 子项说明
1. 有序要点

### ⚡ 性能与架构优化
* AutoHide 待机释放 GPU 纹理

### 🐛 问题修复
- 修复高分屏缩放对齐

### 🙏 社区致谢
- 感谢 `@SHENRUN622` 反馈 #57
";
        let parsed = parse_release_notes(md, Locale::ZhCn);
        assert_eq!(parsed.sections.len(), 4);
        assert_eq!(parsed.sections[0].tone, ReleaseSectionTone::FeatureBlue);
        assert_eq!(parsed.sections[0].items.len(), 3);
        assert_eq!(parsed.sections[0].items[1].indent_level, 1);
        assert_eq!(
            parsed.sections[0].items[2].bullet,
            ReleaseBulletKind::Ordered(1)
        );
        assert_eq!(parsed.sections[1].tone, ReleaseSectionTone::PerfGreen);
        assert_eq!(parsed.sections[2].tone, ReleaseSectionTone::FixPurple);
        assert_eq!(parsed.sections[3].tone, ReleaseSectionTone::NeutralSlate);

        let fallback = parse_release_notes("   ", Locale::EnUs);
        assert_eq!(fallback.sections.len(), 1);
        assert_eq!(fallback.total_items(), 1);
    }
}
