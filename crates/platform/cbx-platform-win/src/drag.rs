//! Windows OLE `DoDragDrop` native drag-out backend supporting `CF_UNICODETEXT`, `CF_TEXT`,
//! `CF_OEMTEXT`, `UniformResourceLocatorW`, `UniformResourceLocator`, `Preferred DropEffect`,
//! `CF_HDROP`, and optional `28×28` rounded floating cursor badges (`IDragSourceHelper`) via
//! self-contained COM `IDataObject`, `IDropSource`, and `IEnumFORMATETC` vtables.

use cbx_domain::{NativeDragBadgeVisual, NativeDragData, NativeDragOutcome};
use cbx_platform_shared::DragBackend;

/// Windows native implementation of [`DragBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinDragBackend;

impl WinDragBackend {
    pub const fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "windows")]
mod win_drag {
    use cbx_domain::{NativeDragBadgeVisual, NativeDragData, NativeDragOutcome};
    use cbx_platform_shared::{
        ActiveNativeDragGuard, DRAG_BADGE_BITMAP_DIM, encode_drop_files, encode_unicode_text,
        is_http_url, rasterize_drag_badge_bgra,
    };
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, VK_LBUTTON};
    use windows::core::PCWSTR;

    use crate::ffi::ole::{
        CF_HDROP, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT, ComHandle, DRAGDROP_S_CANCEL,
        DRAGDROP_S_DROP, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DoDragDrop,
        DragDataObject, OLE_ANSI_TEXT_MAX_BYTES, OleInitGuard, SimpleDropSource,
        attach_drag_badge_to_data_object, data_obj_release, drop_source_release, encode_cf_oemtext,
        encode_cf_text,
    };
    use crate::ffi::win32_hwnd::is_vk_down;

    pub(super) struct OleDragPayload {
        pub(super) primary_cf: u16,
        pub(super) entries: Vec<(u16, Vec<u8>)>,
        pub(super) allowed_effects: u32,
    }

    fn register_clipboard_format_ascii(name: &str) -> Option<u16> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is a valid NUL-terminated UTF-16 string for `RegisterClipboardFormatW`.
        let id = unsafe { RegisterClipboardFormatW(PCWSTR(wide.as_ptr())) };
        u16::try_from(id).ok().filter(|&v| v != 0)
    }

    pub(super) const fn should_include_legacy_ansi_formats(byte_len: usize) -> bool {
        byte_len <= OLE_ANSI_TEXT_MAX_BYTES
    }

    pub(super) fn build_ole_entries(data: &NativeDragData) -> Option<OleDragPayload> {
        let cf_preferred = register_clipboard_format_ascii("Preferred DropEffect");
        match data {
            NativeDragData::Text(text) => {
                if text.is_empty() {
                    return None;
                }
                let mut entries = vec![(CF_UNICODETEXT, encode_unicode_text(text))];
                if should_include_legacy_ansi_formats(text.len()) {
                    entries.push((CF_TEXT, encode_cf_text(text)));
                    entries.push((CF_OEMTEXT, encode_cf_oemtext(text)));
                }
                let mut allowed_effects = DROPEFFECT_COPY | DROPEFFECT_MOVE;
                let trimmed = text.trim();
                if is_http_url(trimmed) {
                    if let Some(cf_url_w) =
                        register_clipboard_format_ascii("UniformResourceLocatorW")
                    {
                        entries.push((cf_url_w, encode_unicode_text(trimmed)));
                    }
                    if let Some(cf_url_a) =
                        register_clipboard_format_ascii("UniformResourceLocator")
                    {
                        entries.push((cf_url_a, encode_cf_text(trimmed)));
                    }
                    allowed_effects |= DROPEFFECT_LINK;
                }
                if let Some(cf_pref) = cf_preferred {
                    entries.push((cf_pref, DROPEFFECT_COPY.to_le_bytes().to_vec()));
                }
                Some(OleDragPayload {
                    primary_cf: CF_UNICODETEXT,
                    entries,
                    allowed_effects,
                })
            }
            NativeDragData::Files(paths) => {
                if paths.iter().all(|p| p.as_os_str().is_empty()) {
                    return None;
                }
                let mut entries = vec![(CF_HDROP, encode_drop_files(paths))];
                if let Some(cf_pref) = cf_preferred {
                    entries.push((cf_pref, DROPEFFECT_COPY.to_le_bytes().to_vec()));
                }
                Some(OleDragPayload {
                    primary_cf: CF_HDROP,
                    entries,
                    allowed_effects: DROPEFFECT_COPY,
                })
            }
        }
    }

    pub(super) fn start_ole_drag(
        data: &NativeDragData,
        badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome {
        let Some(OleDragPayload {
            primary_cf,
            entries,
            allowed_effects,
        }) = build_ole_entries(data)
        else {
            return NativeDragOutcome::Cancelled;
        };

        if !is_vk_down(i32::from(VK_LBUTTON.0)) {
            return NativeDragOutcome::Cancelled;
        }

        let Some(_ole_guard) = OleInitGuard::enter() else {
            return NativeDragOutcome::Unsupported;
        };
        let _drag_flag_guard = ActiveNativeDragGuard::enter();

        // SAFETY: `ReleaseCapture` safely releases mouse capture on the calling UI thread if held.
        unsafe {
            let _ = ReleaseCapture();
        }

        let data_obj = ComHandle {
            ptr: DragDataObject::new_raw(entries).cast(),
            release_fn: data_obj_release,
        };
        if let Some(badge_visual) = badge {
            let bgra = rasterize_drag_badge_bgra(badge_visual);
            let dim = DRAG_BADGE_BITMAP_DIM as i32;
            let attached = attach_drag_badge_to_data_object(data_obj.ptr, dim, dim, &bgra);
            tracing::debug!(attached, label = %badge_visual.label, "attached OLE floating drag badge");
        }
        let drop_source = ComHandle {
            ptr: SimpleDropSource::new_raw().cast(),
            release_fn: drop_source_release,
        };

        let mut effect = 0u32;
        // SAFETY: Both `data_obj.ptr` (`IDataObject`) and `drop_source.ptr` (`IDropSource`) are
        // valid refcounted COM interfaces alive across `DoDragDrop`; OLE is initialized by `_ole_guard`.
        let hr = unsafe { DoDragDrop(data_obj.ptr, drop_source.ptr, allowed_effects, &mut effect) };

        let outcome = if hr == DRAGDROP_S_DROP && effect != 0 {
            NativeDragOutcome::Dropped
        } else if hr == DRAGDROP_S_CANCEL || hr == DRAGDROP_S_DROP {
            NativeDragOutcome::Cancelled
        } else {
            NativeDragOutcome::Unsupported
        };
        tracing::debug!(
            cf_format = primary_cf,
            allowed_effects,
            hr,
            effect,
            ?outcome,
            "OLE native drag finished"
        );
        outcome
    }
}

#[cfg(target_os = "windows")]
impl DragBackend for WinDragBackend {
    fn start_native_drag(&self, data: &NativeDragData) -> NativeDragOutcome {
        win_drag::start_ole_drag(data, None)
    }

    fn start_native_drag_with_badge(
        &self,
        data: &NativeDragData,
        badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome {
        win_drag::start_ole_drag(data, badge)
    }
}

#[cfg(not(target_os = "windows"))]
impl DragBackend for WinDragBackend {
    fn start_native_drag(&self, _data: &NativeDragData) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }

    fn start_native_drag_with_badge(
        &self,
        _data: &NativeDragData,
        _badge: Option<&NativeDragBadgeVisual>,
    ) -> NativeDragOutcome {
        NativeDragOutcome::Unsupported
    }
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::ffi::ole::{
        CF_HDROP, CF_OEMTEXT, CF_TEXT, CF_UNICODETEXT, DROPEFFECT_COPY, DROPEFFECT_LINK,
        DROPEFFECT_MOVE, OLE_ANSI_TEXT_MAX_BYTES,
    };
    use win_drag::{build_ole_entries, should_include_legacy_ansi_formats};

    #[test]
    fn start_native_drag_cancels_cleanly_for_empty_payloads() {
        let backend = WinDragBackend::new();
        let badge = NativeDragBadgeVisual::new("URL", 0xDBEAFE, 0x1D4ED8);
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Text(String::new())),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend
                .start_native_drag_with_badge(&NativeDragData::Text(String::new()), Some(&badge)),
            NativeDragOutcome::Cancelled
        );
        assert_eq!(
            backend.start_native_drag(&NativeDragData::Files(Vec::new())),
            NativeDragOutcome::Cancelled
        );
    }

    #[test]
    fn build_ole_entries_files_advertises_copy_only_and_hdrop() {
        let built = build_ole_entries(&NativeDragData::Files(vec![PathBuf::from(
            r"C:\Temp\sample.png",
        )]));
        assert!(built.is_some());
        if let Some(payload) = built {
            assert_eq!(payload.primary_cf, CF_HDROP);
            assert_eq!(payload.allowed_effects, DROPEFFECT_COPY);
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_HDROP));
        }
    }

    #[test]
    fn build_ole_entries_skips_legacy_ansi_formats_for_large_text_payloads() {
        assert!(should_include_legacy_ansi_formats(OLE_ANSI_TEXT_MAX_BYTES));
        assert!(!should_include_legacy_ansi_formats(
            OLE_ANSI_TEXT_MAX_BYTES + 1
        ));

        let small = build_ole_entries(&NativeDragData::Text("short drag text".to_owned()));
        assert!(small.is_some());
        if let Some(payload) = small {
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_UNICODETEXT));
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_TEXT));
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_OEMTEXT));
        }

        let boundary =
            build_ole_entries(&NativeDragData::Text("a".repeat(OLE_ANSI_TEXT_MAX_BYTES)));
        assert!(boundary.is_some());
        if let Some(payload) = boundary {
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_UNICODETEXT));
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_TEXT));
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_OEMTEXT));
        }

        let large = build_ole_entries(&NativeDragData::Text(
            "b".repeat(OLE_ANSI_TEXT_MAX_BYTES + 1),
        ));
        assert!(large.is_some());
        if let Some(payload) = large {
            assert_eq!(payload.primary_cf, CF_UNICODETEXT);
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_UNICODETEXT));
            assert!(!payload.entries.iter().any(|(cf, _)| *cf == CF_TEXT));
            assert!(!payload.entries.iter().any(|(cf, _)| *cf == CF_OEMTEXT));
        }

        let url_built = build_ole_entries(&NativeDragData::Text(
            "https://github.com/GXSZone/ClipboardX".to_owned(),
        ));
        assert!(url_built.is_some());
        if let Some(payload) = url_built {
            assert_eq!(payload.primary_cf, CF_UNICODETEXT);
            assert_eq!(
                payload.allowed_effects,
                DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK
            );
            assert!(payload.entries.iter().any(|(cf, _)| *cf == CF_OEMTEXT));
            assert!(payload.entries.len() >= 5);
        }
    }
}
