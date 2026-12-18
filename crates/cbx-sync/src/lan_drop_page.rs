//! Self-contained bilingual HTML/CSS/JS portal page served by [`crate::lan_drop::LanDropServer`]
//! during an active on-demand LAN Quick Drop session.
//!
//! Security and runtime invariants:
//! - Zero external assets, fonts, stylesheets, or CDN scripts (100% offline-capable).
//! - Session base path and server size/dimension limits are injected via script-safe JSON encoding.
//! - Uploads flow through a strict single-flight FIFO queue so multi-image drops, rapid Ctrl/Cmd+V
//!   pastes, and back-to-back text sends never saturate `MAX_LAN_DROP_CONCURRENT_CONNS`.
//! - All user-supplied text, filenames, and server replies render via `textContent` (zero HTML injection).

const PORTAL_HTML_TEMPLATE: &str = include_str!("../assets/lan_drop_portal.html");

/// Encodes a string into a JavaScript string literal safe for inline `<script>` embedding,
/// escaping HTML tag terminators and Unicode line separators to prevent script-breakout injection.
pub(crate) fn encode_inline_js_string(value: &str) -> String {
    let json = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned());
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Renders the self-contained Quick Drop web portal HTML bound strictly to the active one-time
/// session `token` and server upload ceilings (`max_body_bytes`, `max_image_dim`).
pub(crate) fn render_portal_html(token: &str, max_body_bytes: usize, max_image_dim: u32) -> String {
    let base_literal = encode_inline_js_string(&format!("/d/{token}"));
    PORTAL_HTML_TEMPLATE
        .replace("__CBX_BASE__", &base_literal)
        .replace("__CBX_MAX_BODY_BYTES__", &max_body_bytes.to_string())
        .replace("__CBX_MAX_IMAGE_DIM__", &max_image_dim.to_string())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use crate::lan_drop::{MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM};

    use super::*;

    #[test]
    fn portal_html_embeds_bilingual_controls_paste_drag_drop_and_serial_queue() {
        let token = "0123456789abcdef0123456789abcdef";
        let html = render_portal_html(token, MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM);

        assert!(html.contains("<title>ClipboardX Quick Drop</title>"));
        assert!(html.contains(&format!("const BASE=\"/d/{token}\";")));
        assert!(html.contains(&format!("const MAX_BODY_BYTES={MAX_LAN_DROP_BODY_BYTES};")));
        assert!(html.contains(&format!("const MAX_IMAGE_DIM={MAX_LAN_DROP_IMAGE_DIM};")));
        assert!(!html.contains("__CBX_"));

        // Bilingual UI and navigator.language auto-detection with Zh/EN toggle.
        assert!(html.contains("id=\"lang-zh\""));
        assert!(html.contains("id=\"lang-en\""));
        assert!(html.contains("navigator.language"));
        assert!(html.contains("ClipboardX 局域网秒传"));
        assert!(html.contains("发送到桌面"));
        assert!(html.contains("拉取桌面剪贴板"));

        // PC clipboard paste, global drag-and-drop, and multi-select image input.
        assert!(html.contains("window.addEventListener(\"paste\""));
        assert!(html.contains("clipboardData"));
        assert!(html.contains("if(document.activeElement===txtEl)return;"));
        assert!(html.contains("window.addEventListener(\"dragover\""));
        assert!(html.contains("window.addEventListener(\"drop\""));
        assert!(html.contains("<input id=\"img-in\" type=\"file\" accept=\"image/*\" multiple>"));

        // Continuous multi-send shortcut, strict single-flight FIFO queue, and session log.
        assert!(html.contains("(e.ctrlKey||e.metaKey)&&e.key===\"Enter\""));
        assert!(html.contains("async function drainQueue()"));
        assert!(html.contains("if(draining)return;"));
        assert!(html.contains("id=\"queue-list\""));
        assert!(html.contains("id=\"clear-history\""));

        // Offline zero-external-dependency invariant and zero unsafe innerHTML sinks.
        assert!(!html.contains("http://"));
        assert!(!html.contains("https://"));
        assert!(!html.contains("innerHTML"));
    }

    #[test]
    fn counterexample_script_tag_breakout_token_is_safely_escaped_in_inline_js() {
        let hostile = "abc\"</script><script>alert(1)</script>&\u{2028}\u{2029}";
        let html = render_portal_html(hostile, MAX_LAN_DROP_BODY_BYTES, MAX_LAN_DROP_IMAGE_DIM);

        assert!(!html.contains("<script>alert(1)"));
        assert_eq!(
            html.matches("</script>").count(),
            1,
            "inline portal must contain exactly one closing </script> tag"
        );
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(html.contains("\\u2028"));
        assert!(html.contains("\\u2029"));
    }

    proptest! {
        #[test]
        fn property_render_portal_html_always_substitutes_placeholders_and_isolates_script_tags(
            raw_token in "[ -~]{0,64}",
            body_limit in 1usize..=67_108_864usize,
            dim_limit in 1u32..=32_768u32,
        ) {
            let html = render_portal_html(&raw_token, body_limit, dim_limit);
            prop_assert!(!html.contains("__CBX_BASE__"));
            prop_assert!(!html.contains("__CBX_MAX_BODY_BYTES__"));
            prop_assert!(!html.contains("__CBX_MAX_IMAGE_DIM__"));
            prop_assert_eq!(html.matches("<script>").count(), 1);
            prop_assert_eq!(html.matches("</script>").count(), 1);
            prop_assert!(!html.contains("http://"));
            prop_assert!(!html.contains("https://"));
            prop_assert!(!html.contains("innerHTML"));
        }
    }
}
