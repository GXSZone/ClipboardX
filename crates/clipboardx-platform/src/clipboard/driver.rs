#![forbid(unsafe_code)]

#[cfg(not(target_os = "linux"))]
use clipboard_rs::ContentFormat;
use clipboard_rs::common::RustImage;
use clipboard_rs::{Clipboard, ClipboardContext, RustImageData};
use clipboardx_model::PlatformError;
use clipboardx_platform_shared::{
    clipboard_read_backoff_ms_for_app, is_heavy_deferred_design_format,
};

/// Native OS clipboard format identifier for raw PNG byte streams used on the zero-decode fast path.
#[cfg(target_os = "windows")]
const NATIVE_PNG_CLIPBOARD_FORMAT: &str = "PNG";
#[cfg(target_os = "macos")]
const NATIVE_PNG_CLIPBOARD_FORMAT: &str = "public.png";
#[cfg(target_os = "linux")]
const NATIVE_PNG_CLIPBOARD_FORMAT: &str = "image/png";
#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
const NATIVE_PNG_CLIPBOARD_FORMAT: &str = "image/png";

pub(super) fn clipboard_backoff_ms_for_window(app_name: Option<&str>, app_id: Option<&str>) -> u64 {
    let from_name = app_name.map(clipboard_read_backoff_ms_for_app).unwrap_or(0);
    let from_id = app_id.map(clipboard_read_backoff_ms_for_app).unwrap_or(0);
    from_name.max(from_id)
}

pub(super) const fn is_clipboard_sequence_superseded(
    entry_seq: Option<u64>,
    current_seq: Option<u64>,
) -> bool {
    match (entry_seq, current_seq) {
        (Some(before), Some(after)) => after != before,
        _ => false,
    }
}

pub(super) fn should_skip_deferred_image_read(
    deferred_word_link_object: bool,
    formats: &[String],
) -> bool {
    deferred_word_link_object
        || formats
            .iter()
            .any(|fmt| is_heavy_deferred_design_format(fmt))
}

fn has_native_png_format(ctx: &ClipboardContext) -> bool {
    #[cfg(target_os = "linux")]
    {
        // On both Linux X11 and Wayland backends in `clipboard-rs`, `ContentFormat::Image`
        // already checks the `"image/png"` MIME target, avoiding a redundant IPC round-trip.
        let _ = ctx;
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        ctx.has(ContentFormat::Other(NATIVE_PNG_CLIPBOARD_FORMAT.to_owned()))
    }
}

pub(super) fn read_native_png_bytes(ctx: &ClipboardContext) -> Option<Vec<u8>> {
    if has_native_png_format(ctx) {
        ctx.get_buffer(NATIVE_PNG_CLIPBOARD_FORMAT).ok()
    } else {
        None
    }
}

#[cfg(any(target_os = "windows", test))]
fn write_windows_png_with_fallback<E, MultiFn, FallbackFn>(
    mut write_multi: MultiFn,
    mut write_fallback: FallbackFn,
) -> Result<bool, E>
where
    MultiFn: FnMut() -> Result<(), E>,
    FallbackFn: FnMut() -> Result<(), E>,
{
    match write_multi() {
        Ok(()) => Ok(true),
        Err(_) => {
            write_fallback()?;
            Ok(false)
        }
    }
}

pub(super) fn write_image_png_to_clipboard(
    ctx: &ClipboardContext,
    png_bytes: &[u8],
) -> Result<(), PlatformError> {
    #[cfg(target_os = "windows")]
    {
        let img = RustImageData::from_bytes(png_bytes)
            .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
        let mut multi_contents = Some(vec![
            clipboard_rs::ClipboardContent::Other("PNG".to_owned(), png_bytes.to_vec()),
            clipboard_rs::ClipboardContent::Image(img),
        ]);
        write_windows_png_with_fallback(
            || {
                let contents = multi_contents
                    .take()
                    .ok_or_else(|| PlatformError::Clipboard("missing image payload".to_owned()))?;
                ctx.set(contents)
                    .map_err(|err| PlatformError::Clipboard(format!("set png+dib failed: {err}")))
            },
            || {
                let fallback_img = RustImageData::from_bytes(png_bytes)
                    .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
                ctx.set_image(fallback_img)
                    .map_err(|err| PlatformError::Clipboard(format!("set image failed: {err}")))
            },
        )?;
        Ok(())
    }
    #[cfg(not(target_os = "windows"))]
    {
        let img = RustImageData::from_bytes(png_bytes)
            .map_err(|err| PlatformError::Clipboard(format!("decode png failed: {err}")))?;
        ctx.set_image(img)
            .map_err(|err| PlatformError::Clipboard(format!("set image failed: {err}")))
    }
}

#[cfg(test)]
mod tests {
    use clipboardx_model::ClipboardPayload;

    use super::*;
    use crate::clipboard::codec::{
        ClipboardReadOutcome, MAX_CLIP_TEXT_BYTES, resolve_clipboard_text_or_image_payload,
    };

    #[test]
    fn heavy_deferred_design_formats_skip_bitmap_rasterization_while_keeping_valid_text() {
        let ps_formats = vec!["Adobe Photoshop Image".to_owned(), "CF_DIB".to_owned()];
        assert!(should_skip_deferred_image_read(false, &ps_formats));

        let mut img_called = false;
        let ps_object_only = resolve_clipboard_text_or_image_payload(
            None,
            None,
            None,
            true,
            should_skip_deferred_image_read(false, &ps_formats),
            MAX_CLIP_TEXT_BYTES,
            || {
                img_called = true;
                None
            },
        );
        assert!(!img_called);
        assert_eq!(ps_object_only, ClipboardReadOutcome::Skipped);

        // Copying text from a Photoshop/AutoCAD text box still captures the plain text cleanly.
        let cad_formats = vec!["AutoCAD.r24".to_owned(), "CF_UNICODETEXT".to_owned()];
        let mut cad_img_called = false;
        let cad_text = resolve_clipboard_text_or_image_payload(
            Some("DIMENSION_LABEL_42".to_owned()),
            None,
            None,
            true,
            should_skip_deferred_image_read(false, &cad_formats),
            MAX_CLIP_TEXT_BYTES,
            || {
                cad_img_called = true;
                None
            },
        );
        assert!(!cad_img_called);
        assert!(matches!(
            cad_text,
            ClipboardReadOutcome::Captured(ClipboardPayload::Text { ref plain }, _)
                if plain == "DIMENSION_LABEL_42"
        ));
    }

    #[test]
    fn windows_png_alpha_write_prefers_multi_format_and_falls_back_cleanly() {
        let mut fallback_called = false;
        let ok_multi = write_windows_png_with_fallback::<&str, _, _>(
            || Ok(()),
            || {
                fallback_called = true;
                Ok(())
            },
        );
        assert_eq!(ok_multi, Ok(true));
        assert!(!fallback_called);

        let mut fallback_called_2 = false;
        let ok_fallback = write_windows_png_with_fallback::<&str, _, _>(
            || Err("multi-format unsupported"),
            || {
                fallback_called_2 = true;
                Ok(())
            },
        );
        assert_eq!(ok_fallback, Ok(false));
        assert!(fallback_called_2);

        let both_failed = write_windows_png_with_fallback::<&str, _, _>(
            || Err("multi failed"),
            || Err("fallback failed"),
        );
        assert_eq!(both_failed, Err("fallback failed"));
    }

    #[test]
    fn backoff_and_sequence_supersede_behave_accurately() {
        assert_eq!(clipboard_backoff_ms_for_window(Some("mstsc.exe"), None), 80);
        assert_eq!(
            clipboard_backoff_ms_for_window(None, Some(r"C:\Windows\System32\SnippingTool.exe")),
            100
        );
        assert_eq!(
            clipboard_backoff_ms_for_window(Some("soffice.bin"), None),
            60
        );
        assert_eq!(clipboard_backoff_ms_for_window(Some("Notepad"), None), 0);

        assert!(is_clipboard_sequence_superseded(Some(10), Some(11)));
        assert!(!is_clipboard_sequence_superseded(Some(10), Some(10)));
        assert!(!is_clipboard_sequence_superseded(None, Some(11)));
    }
}
