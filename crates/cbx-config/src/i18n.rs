//! Zero-proc-macro bilingual localization engine parsing `locales/{zh-CN,en-US}.yml` once
//! on first lookup and supporting `%{var}` placeholder interpolation.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, Ordering};

const ZH_CN_YAML: &str = include_str!("../../../locales/zh-CN.yml");
const EN_US_YAML: &str = include_str!("../../../locales/en-US.yml");

const LOCALE_ZH_CN: u8 = 0;
const LOCALE_EN_US: u8 = 1;

static ACTIVE_LOCALE: AtomicU8 = AtomicU8::new(LOCALE_ZH_CN);

struct Catalog {
    zh_cn: HashMap<String, &'static str>,
    en_us: HashMap<String, &'static str>,
    unescaped_zh: HashMap<String, String>,
    unescaped_en: HashMap<String, String>,
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let (zh_cn, unescaped_zh) = parse_locale_yaml(ZH_CN_YAML);
        let (en_us, unescaped_en) = parse_locale_yaml(EN_US_YAML);
        Catalog {
            zh_cn,
            en_us,
            unescaped_zh,
            unescaped_en,
        }
    })
}

/// Returns the list of bundled UI locale codes.
pub const fn available_locales() -> &'static [&'static str] {
    &["zh-CN", "en-US"]
}

/// Updates the process-wide active UI locale (`"zh-CN"` or `"en-US"`, defaulting to `"zh-CN"`).
pub fn set_locale(code: &str) {
    let next = if code.eq_ignore_ascii_case("en-US") || code.eq_ignore_ascii_case("en") {
        LOCALE_EN_US
    } else {
        LOCALE_ZH_CN
    };
    ACTIVE_LOCALE.store(next, Ordering::Release);
}

/// Returns the currently active UI locale code (`"zh-CN"` or `"en-US"`).
pub fn current_locale() -> &'static str {
    match ACTIVE_LOCALE.load(Ordering::Acquire) {
        LOCALE_EN_US => "en-US",
        _ => "zh-CN",
    }
}

/// Returns `true` when the active UI locale is Simplified Chinese (zero allocation).
pub fn is_zh_locale() -> bool {
    ACTIVE_LOCALE.load(Ordering::Acquire) != LOCALE_EN_US
}

/// Looks up `key` in the active locale (falling back to `zh-CN`, then returning `key` itself).
pub fn translate(key: &str) -> Cow<'static, str> {
    translate_in_locale(current_locale(), key)
}

/// Looks up `key` in an explicit `locale` without mutating process-wide state.
pub fn translate_in_locale(locale: &str, key: &str) -> Cow<'static, str> {
    let cat = catalog();
    let is_en = locale.eq_ignore_ascii_case("en-US") || locale.eq_ignore_ascii_case("en");
    if is_en {
        if let Some(&s) = cat.en_us.get(key) {
            return Cow::Borrowed(s);
        }
        if let Some(s) = cat.unescaped_en.get(key) {
            return Cow::Owned(s.clone());
        }
    }
    if let Some(&s) = cat.zh_cn.get(key) {
        return Cow::Borrowed(s);
    }
    if let Some(s) = cat.unescaped_zh.get(key) {
        return Cow::Owned(s.clone());
    }
    Cow::Owned(key.to_owned())
}

/// Looks up `key` in `locale` (or active locale when `None`) and replaces `%{name}` placeholders.
pub fn translate_args(
    locale: Option<&str>,
    key: &str,
    args: &[(&str, String)],
) -> Cow<'static, str> {
    let base = match locale {
        Some(loc) => translate_in_locale(loc, key),
        None => translate(key),
    };
    if args.is_empty() || !base.contains("%{") {
        return base;
    }
    let mut rendered = base.into_owned();
    for (name, val) in args {
        let token = format!("%{{{name}}}");
        if rendered.contains(&token) {
            rendered = rendered.replace(&token, val);
        }
    }
    Cow::Owned(rendered)
}

fn parse_locale_yaml(
    yaml: &'static str,
) -> (HashMap<String, &'static str>, HashMap<String, String>) {
    let mut borrowed = HashMap::with_capacity(384);
    let mut owned = HashMap::new();
    let mut stack: Vec<(usize, &'static str)> = Vec::with_capacity(6);

    for raw_line in yaml.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = trimmed_end.len() - trimmed.len();
        let Some((key_part, val_part)) = trimmed.split_once(':') else {
            continue;
        };
        let key_seg = key_part.trim();
        while stack.last().is_some_and(|(d, _)| *d >= indent) {
            stack.pop();
        }
        let val = val_part.trim();
        if val.is_empty() {
            stack.push((indent, key_seg));
            continue;
        }

        let mut full_key = String::with_capacity(48);
        for (_, seg) in &stack {
            full_key.push_str(seg);
            full_key.push('.');
        }
        full_key.push_str(key_seg);

        if let Some(inner) = val.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if inner.contains('\\') {
                owned.insert(full_key, unescape_double_quoted(inner));
            } else {
                borrowed.insert(full_key, inner);
            }
        } else if let Some(inner) = val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            if inner.contains("''") {
                owned.insert(full_key, inner.replace("''", "'"));
            } else {
                borrowed.insert(full_key, inner);
            }
        } else {
            borrowed.insert(full_key, val);
        }
    }

    (borrowed, owned)
}

fn unescape_double_quoted(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Translates a dotted localization key with optional `locale = expr` and `name = value` bindings,
/// returning `std::borrow::Cow<'static, str>`.
#[macro_export]
macro_rules! t {
    ($key:expr) => {
        $crate::i18n::translate($key)
    };
    ($key:expr, locale = $loc:expr $(, $name:ident = $val:expr)* $(,)?) => {
        $crate::i18n::translate_args(
            Some($loc),
            $key,
            &[$((stringify!($name), ($val).to_string())),*],
        )
    };
    ($key:expr $(, $name:ident = $val:expr)+ $(,)?) => {
        $crate::i18n::translate_args(
            None,
            $key,
            &[$((stringify!($name), ($val).to_string())),*],
        )
    };
}

#[cfg(test)]
mod tests {
    use cbx_domain::{CapabilityBlockReason, CapabilityDegradeReason};

    use super::*;

    #[test]
    fn translates_both_locales_and_interpolates_escaped_multiline_placeholders() {
        assert!(available_locales().contains(&"zh-CN"));
        assert!(available_locales().contains(&"en-US"));

        set_locale("zh-CN");
        assert_eq!(&*crate::t!("filter.all"), "全部");
        assert_eq!(&*crate::t!("search.count_items", count = 42), "42 条");

        set_locale("en-US");
        assert_eq!(&*crate::t!("filter.all"), "All");
        assert_eq!(&*crate::t!("search.count_items", count = 42), "42 items");

        let msg_zh = crate::t!(
            "app.startup_failed_message",
            locale = "zh-CN",
            error = "disk locked",
            logs_dir = "/tmp/cbx"
        );
        assert!(msg_zh.contains('\n'));
        assert!(msg_zh.contains("disk locked"));
        assert!(msg_zh.contains("/tmp/cbx"));

        set_locale("zh-CN");
    }

    #[test]
    fn all_structured_capability_reasons_resolve_in_both_locales() {
        let degrade_reasons = [
            CapabilityDegradeReason::RequiresCompositorSupport,
            CapabilityDegradeReason::RequiresPortalPermission,
            CapabilityDegradeReason::RequiresAccessibilityPermission,
            CapabilityDegradeReason::RequiresClipboardAccessPermission,
            CapabilityDegradeReason::AdaptivePollingFallback,
            CapabilityDegradeReason::WaylandXWaylandBridge,
            CapabilityDegradeReason::VolatileAppSigningIdentity,
            CapabilityDegradeReason::UnprotectedLocalFallback,
            CapabilityDegradeReason::RdpOrVirtualSession,
        ];
        let block_reasons = [
            CapabilityBlockReason::MissingAccessibilityPermission,
            CapabilityBlockReason::ClipboardAccessDenied,
            CapabilityBlockReason::CompositorProtocolMissing,
            CapabilityBlockReason::WaylandFocusIsolation,
            CapabilityBlockReason::WaylandGlobalHotkeyRestricted,
            CapabilityBlockReason::WaylandDragProtocolUnavailable,
            CapabilityBlockReason::SecureEventInputActive,
            CapabilityBlockReason::UnsupportedByDisplayServer,
            CapabilityBlockReason::ClipboardWatchUnavailable,
        ];

        for key in degrade_reasons
            .iter()
            .map(|r| r.locale_key())
            .chain(block_reasons.iter().map(|r| r.locale_key()))
        {
            let zh = translate_in_locale("zh-CN", key);
            let en = translate_in_locale("en-US", key);
            assert!(
                !zh.trim().is_empty() && &*zh != key,
                "missing zh-CN for {key}"
            );
            assert!(
                !en.trim().is_empty() && &*en != key,
                "missing en-US for {key}"
            );
        }

        let tahoe_zh = translate_in_locale(
            "zh-CN",
            CapabilityDegradeReason::RequiresClipboardAccessPermission.locale_key(),
        );
        let tahoe_en = translate_in_locale(
            "en-US",
            CapabilityDegradeReason::RequiresClipboardAccessPermission.locale_key(),
        );
        assert!(tahoe_zh.contains("系统设置 → 隐私与安全性 → 从其他 App 粘贴 → 允许"));
        assert!(
            tahoe_en
                .contains("System Settings → Privacy & Security → Paste from Other Apps → Allow")
        );
    }
}
