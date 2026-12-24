//! Pure-Rust `zbus` client for the GNOME Shell Wayland companion bridge v2 (`org.clipboardx.GnomeBridge`).
//!
//! Communicates exclusively over the active user's local D-Bus session bus gated by a `0o600`
//! 256-bit session authentication token (`gnome-bridge.token`). Provides event-driven
//! `ClipboardChanged` signal watching, bounded MIME transfers, multi-MIME selection publishing
//! (preserving `x-kde-passwordManagerHint` and secondary RichText/URI/native representations),
//! and foreground window metadata queries.

use std::collections::HashSet;

use cbx_domain::{ActiveWindowInfo, ClipboardPayload, ClipboardWriteBatch};

use super::gnome_extension::GNOME_BRIDGE_PROTOCOL_VERSION;
use super::wayland_mime::build_wayland_source_batch_mime_entries;

const MAX_SANITARY_MIME_COUNT: usize = 256;
const MAX_SANITARY_MIME_LEN: usize = 256;
const MAX_RUNNING_APPS_COUNT: usize = 128;

/// Raw foreground window metadata returned by `org.clipboardx.GnomeBridge.GetActiveWindow`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GnomeActiveWindowRecord {
    pub app_name: String,
    pub wm_class: String,
    pub title: String,
    pub is_fullscreen: bool,
    pub pid: u32,
}

/// Complete multi-MIME selection batch prepared for `org.clipboardx.GnomeBridge.WriteSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GnomeBridgeSelectionPayload {
    pub primary_mime: String,
    pub entries: Vec<(String, Vec<u8>)>,
    pub confidential: bool,
}

/// Validates whether a reported bridge protocol version is compatible with this v2 client.
pub const fn is_gnome_bridge_protocol_compatible(version: Option<u32>) -> bool {
    matches!(version, Some(ver) if ver >= GNOME_BRIDGE_PROTOCOL_VERSION)
}

fn sanitize_single_line_label(raw: &str, max_chars: usize) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// Sanitizes MIME type lists returned by the GNOME Shell bridge, stripping control characters,
/// rejecting empty or overly long entries, deduplicating case-sensitively, and bounding count.
pub fn sanitize_gnome_mime_list(raw: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len().min(MAX_SANITARY_MIME_COUNT));
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_SANITARY_MIME_LEN
            || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
            if out.len() >= MAX_SANITARY_MIME_COUNT {
                break;
            }
        }
    }
    out
}

/// Converts a raw GNOME bridge foreground window tuple into canonical [`ActiveWindowInfo`].
pub fn map_gnome_active_window(record: &GnomeActiveWindowRecord) -> ActiveWindowInfo {
    let wm_class = sanitize_single_line_label(&record.wm_class, 160);
    let app_name = sanitize_single_line_label(&record.app_name, 160).or_else(|| wm_class.clone());
    let app_id = wm_class.or_else(|| app_name.clone());
    let window_title = sanitize_single_line_label(&record.title, 512);
    ActiveWindowInfo {
        app_name,
        app_id,
        window_title,
    }
}

/// Returns `true` when the GNOME Shell active window belongs to the current ClipboardX process
/// or identifies itself with ClipboardX's Wayland `app_id` / `wm_class`.
pub fn is_own_clipboardx_window(record: &GnomeActiveWindowRecord, own_pid: u32) -> bool {
    if own_pid != 0 && record.pid == own_pid {
        return true;
    }
    let matches_self = |raw: &str| {
        let lower = raw.trim().to_ascii_lowercase();
        lower == "clipboardx"
            || lower.starts_with("clipboardx.")
            || lower == "io.github.gxszone.clipboardx"
    };
    matches_self(&record.wm_class) || matches_self(&record.app_name)
}

/// Deduplicates, filters out ClipboardX itself, and sorts running desktop application labels.
pub fn filter_gnome_running_apps(raw: Vec<String>) -> Vec<String> {
    let mut seen_lower = HashSet::new();
    let mut apps = Vec::new();
    for entry in raw {
        let Some(clean) = sanitize_single_line_label(&entry, 160) else {
            continue;
        };
        let lower = clean.to_ascii_lowercase();
        if lower == "clipboardx"
            || lower.starts_with("clipboardx.")
            || lower == "io.github.gxszone.clipboardx"
        {
            continue;
        }
        if seen_lower.insert(lower) {
            apps.push(clean);
            if apps.len() >= MAX_RUNNING_APPS_COUNT {
                break;
            }
        }
    }
    apps.sort_by_key(|name| name.to_ascii_lowercase());
    apps
}

/// Builds the full multi-MIME GNOME bridge v2 `WriteSelection` payload from `batch`.
///
/// Preserves every canonical representation (`text/plain;charset=utf-8`, `text/html`, `text/rtf`,
/// `image/png`, `text/uri-list`), custom Linux formats, staged file URIs, and the confidential
/// `x-kde-passwordManagerHint = "secret"` marker while choosing a universal `primary_mime` for
/// Mutter's `Meta.SelectionSourceMemory` owner.
pub fn build_gnome_bridge_selection_payload(
    batch: &ClipboardWriteBatch,
) -> GnomeBridgeSelectionPayload {
    let mut entries = build_wayland_source_batch_mime_entries(batch);
    let preferred_primary = match &batch.primary {
        ClipboardPayload::Text { .. } => "text/plain;charset=utf-8",
        ClipboardPayload::RichText { plain, .. } => {
            if !plain.is_empty() {
                "text/plain;charset=utf-8"
            } else if entries.iter().any(|(m, _)| m == "text/html") {
                "text/html"
            } else if entries.iter().any(|(m, _)| m == "text/rtf") {
                "text/rtf"
            } else {
                "text/plain;charset=utf-8"
            }
        }
        ClipboardPayload::Image { .. } => "image/png",
        ClipboardPayload::Files { .. } => "text/uri-list",
    };

    if !entries.iter().any(|(m, _)| m == preferred_primary) {
        entries.insert(0, (preferred_primary.to_owned(), Vec::new()));
    }

    GnomeBridgeSelectionPayload {
        primary_mime: preferred_primary.to_owned(),
        entries,
        confidential: batch.sensitivity.is_confidential(),
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux_imp::{
    GnomeBridgeWatcherHandle, gnome_bridge_clear, gnome_bridge_list_mimes,
    gnome_bridge_list_running_apps, gnome_bridge_query_active_window, gnome_bridge_read_mime,
    gnome_bridge_write_batch, probe_gnome_bridge_active, spawn_gnome_bridge_watcher,
};

#[cfg(target_os = "linux")]
mod linux_imp {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;

    use cbx_domain::{ClipboardWriteBatch, PlatformError};
    use zbus::blocking::{Connection, MessageIterator, Proxy};
    use zbus::message::Type as MessageType;

    use super::{
        GnomeActiveWindowRecord, build_gnome_bridge_selection_payload,
        is_gnome_bridge_protocol_compatible, sanitize_gnome_mime_list,
    };
    use crate::ffi::dbus::has_live_dbus_session_bus;
    use crate::ffi::gnome_extension::{
        GNOME_BRIDGE_DBUS_IFACE, GNOME_BRIDGE_DBUS_NAME, GNOME_BRIDGE_DBUS_PATH,
        default_gnome_bridge_token_path, ensure_or_create_gnome_bridge_token_at,
    };

    const BRIDGE_PROBE_TIMEOUT: Duration = Duration::from_millis(160);
    const BRIDGE_RPC_TIMEOUT: Duration = Duration::from_millis(1800);
    const BRIDGE_RPC_QUEUE_CAP: usize = 16;
    /// Hard per-call D-Bus method timeout configured on the bridge connection. Must be bounded so
    /// a hung GNOME Shell extension cannot block the single RPC worker forever.
    pub(super) const BRIDGE_DBUS_METHOD_TIMEOUT: Duration = Duration::from_millis(2500);

    type BridgeRpcTask = Box<dyn FnOnce(&mut Option<Connection>) + Send + 'static>;

    fn bridge_rpc_sender() -> Option<&'static mpsc::SyncSender<BridgeRpcTask>> {
        static WORKER_TX: std::sync::OnceLock<Option<mpsc::SyncSender<BridgeRpcTask>>> =
            std::sync::OnceLock::new();
        WORKER_TX
            .get_or_init(|| {
                let (tx, rx) = mpsc::sync_channel::<BridgeRpcTask>(BRIDGE_RPC_QUEUE_CAP);
                thread::Builder::new()
                    .name("cbx-gnome-bridge-rpc".to_owned())
                    .spawn(move || {
                        let mut cached_conn: Option<Connection> = None;
                        while let Ok(job) = rx.recv() {
                            job(&mut cached_conn);
                        }
                    })
                    .ok()
                    .map(|_| tx)
            })
            .as_ref()
    }

    /// Builds a session-bus connection whose blocking D-Bus method calls are bounded by
    /// [`BRIDGE_DBUS_METHOD_TIMEOUT`]. Returns `None` when the session bus is unavailable.
    pub(super) fn build_bounded_bridge_connection() -> Option<Connection> {
        zbus::blocking::connection::Builder::session()
            .ok()?
            .method_timeout(BRIDGE_DBUS_METHOD_TIMEOUT)
            .build()
            .ok()
    }

    fn resolve_auth_token() -> Option<String> {
        let path = default_gnome_bridge_token_path()?;
        ensure_or_create_gnome_bridge_token_at(&path).ok()
    }

    fn is_dbus_conn_alive(conn: &Connection) -> bool {
        conn.call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        )
        .is_ok()
    }

    fn run_bridge_rpc<T, F>(timeout: Duration, op: F) -> Option<T>
    where
        T: Send + 'static,
        F: FnOnce(&Connection) -> Option<T> + Send + 'static,
    {
        if !has_live_dbus_session_bus() {
            return None;
        }
        let sender = bridge_rpc_sender()?;
        let (reply_tx, reply_rx) = mpsc::sync_channel(1);
        let job: BridgeRpcTask = Box::new(move |cached_conn| {
            if cached_conn.is_none() {
                *cached_conn = build_bounded_bridge_connection();
            }
            let result = cached_conn.as_ref().and_then(op);
            if result.is_none()
                && cached_conn
                    .as_ref()
                    .is_some_and(|conn| !is_dbus_conn_alive(conn))
            {
                *cached_conn = None;
            }
            let _ = reply_tx.send(result);
        });
        sender.try_send(job).ok()?;
        reply_rx.recv_timeout(timeout).ok().flatten()
    }

    fn make_bridge_proxy(conn: &Connection) -> Option<Proxy<'_>> {
        Proxy::new(
            conn,
            GNOME_BRIDGE_DBUS_NAME,
            GNOME_BRIDGE_DBUS_PATH,
            GNOME_BRIDGE_DBUS_IFACE,
        )
        .ok()
    }

    /// Probes live availability of `org.clipboardx.GnomeBridge` v2+ and ensures the user's
    /// `0o600` session authentication token exists before subsequent RPC calls.
    pub(crate) fn probe_gnome_bridge_active() -> bool {
        let _ = resolve_auth_token();
        let version = run_bridge_rpc(BRIDGE_PROBE_TIMEOUT, |conn| {
            let dbus = Proxy::new(
                conn,
                "org.freedesktop.DBus",
                "/org/freedesktop/DBus",
                "org.freedesktop.DBus",
            )
            .ok()?;
            let owned: bool = dbus
                .call("NameHasOwner", &(GNOME_BRIDGE_DBUS_NAME,))
                .unwrap_or(false);
            if !owned {
                return None;
            }
            let proxy = make_bridge_proxy(conn)?;
            proxy.call::<_, _, u32>("GetVersion", &()).ok()
        });
        is_gnome_bridge_protocol_compatible(version)
    }

    pub(crate) fn gnome_bridge_list_mimes() -> Result<Vec<String>, PlatformError> {
        let token = resolve_auth_token().ok_or_else(|| {
            PlatformError::unsupported("GNOME bridge session token unavailable".to_owned())
        })?;
        run_bridge_rpc(BRIDGE_RPC_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            let mimes: Vec<String> = proxy.call("ListMimeTypes", &(token,)).ok()?;
            Some(sanitize_gnome_mime_list(mimes))
        })
        .ok_or_else(|| {
            PlatformError::unsupported("GNOME Shell clipboard bridge unavailable".to_owned())
        })
    }

    pub(crate) fn gnome_bridge_read_mime(mime: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let token = resolve_auth_token()?;
        let mime_owned = mime.to_owned();
        let bounded = u32::try_from(max_bytes).unwrap_or(u32::MAX);
        let mut bytes = run_bridge_rpc(BRIDGE_RPC_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            let data: Vec<u8> = proxy.call("ReadMime", &(token, mime_owned, bounded)).ok()?;
            (!data.is_empty()).then_some(data)
        })?;
        if bytes.len() > max_bytes {
            bytes.truncate(max_bytes);
        }
        if mime.starts_with("text/") || mime == "UTF8_STRING" {
            cbx_platform_shared::trim_utf8_bytes_to_char_boundary(&mut bytes);
        }
        Some(bytes)
    }

    pub(crate) fn gnome_bridge_write_batch(
        batch: &ClipboardWriteBatch,
    ) -> Result<(), PlatformError> {
        let token = resolve_auth_token().ok_or_else(|| {
            PlatformError::unsupported("GNOME bridge session token unavailable".to_owned())
        })?;
        let payload = build_gnome_bridge_selection_payload(batch);
        let ok = run_bridge_rpc(BRIDGE_RPC_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            proxy
                .call::<_, _, bool>(
                    "WriteSelection",
                    &(
                        token,
                        payload.primary_mime,
                        payload.entries,
                        payload.confidential,
                    ),
                )
                .ok()
        })
        .unwrap_or(false);
        if ok {
            Ok(())
        } else {
            Err(PlatformError::unsupported(
                "GNOME Shell clipboard bridge write unavailable".to_owned(),
            ))
        }
    }

    pub(crate) fn gnome_bridge_clear() -> Result<(), PlatformError> {
        let token = resolve_auth_token().ok_or_else(|| {
            PlatformError::unsupported("GNOME bridge session token unavailable".to_owned())
        })?;
        let ok = run_bridge_rpc(BRIDGE_RPC_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            proxy.call::<_, _, bool>("Clear", &(token,)).ok()
        })
        .unwrap_or(false);
        if ok {
            Ok(())
        } else {
            Err(PlatformError::unsupported(
                "GNOME Shell clipboard bridge clear unavailable".to_owned(),
            ))
        }
    }

    pub(crate) fn gnome_bridge_query_active_window() -> Option<GnomeActiveWindowRecord> {
        let token = resolve_auth_token()?;
        run_bridge_rpc(BRIDGE_PROBE_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            let (app_name, wm_class, title, is_fullscreen, pid): (
                String,
                String,
                String,
                bool,
                u32,
            ) = proxy.call("GetActiveWindow", &(token,)).ok()?;
            Some(GnomeActiveWindowRecord {
                app_name,
                wm_class,
                title,
                is_fullscreen,
                pid,
            })
        })
    }

    pub(crate) fn gnome_bridge_list_running_apps() -> Vec<String> {
        let Some(token) = resolve_auth_token() else {
            return Vec::new();
        };
        run_bridge_rpc(BRIDGE_PROBE_TIMEOUT, move |conn| {
            let proxy = make_bridge_proxy(conn)?;
            let apps: Vec<String> = proxy.call("ListRunningApps", &(token,)).ok()?;
            Some(super::filter_gnome_running_apps(apps))
        })
        .unwrap_or_default()
    }

    /// Running background subscription to `org.clipboardx.GnomeBridge.ClipboardChanged`.
    pub(crate) struct GnomeBridgeWatcherHandle {
        stop_flag: Arc<AtomicBool>,
        conn: Arc<Mutex<Option<Connection>>>,
        worker: Mutex<Option<JoinHandle<()>>>,
    }

    impl GnomeBridgeWatcherHandle {
        pub(crate) fn stop(&self) {
            self.stop_flag.store(true, Ordering::Release);
            if let Ok(mut slot) = self.conn.lock()
                && let Some(conn) = slot.take()
            {
                let _ = conn.close();
            }
            if let Ok(mut slot) = self.worker.lock()
                && let Some(handle) = slot.take()
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }
        }
    }

    impl Drop for GnomeBridgeWatcherHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub(crate) fn spawn_gnome_bridge_watcher<F>(
        mut on_change: F,
    ) -> Result<GnomeBridgeWatcherHandle, PlatformError>
    where
        F: FnMut(u64, Vec<String>) + Send + 'static,
    {
        if !has_live_dbus_session_bus() || !probe_gnome_bridge_active() {
            return Err(PlatformError::unsupported(
                "GNOME Shell clipboard bridge is not active".to_owned(),
            ));
        }

        let conn = Connection::session().map_err(|err| {
            PlatformError::clipboard(format!("GNOME bridge D-Bus session failed: {err}"))
        })?;
        let match_rule = zbus::MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(GNOME_BRIDGE_DBUS_IFACE)
            .and_then(|b| b.path(GNOME_BRIDGE_DBUS_PATH))
            .and_then(|b| b.member("ClipboardChanged"))
            .map(|b| b.build())
            .map_err(|err| {
                PlatformError::clipboard(format!("GNOME bridge signal rule failed: {err}"))
            })?;

        let stream =
            MessageIterator::for_match_rule(match_rule, &conn, Some(64)).map_err(|err| {
                PlatformError::clipboard(format!("GNOME bridge signal subscription failed: {err}"))
            })?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let conn_slot = Arc::new(Mutex::new(Some(conn)));
        let worker_stop = Arc::clone(&stop_flag);
        let worker_conn = Arc::clone(&conn_slot);

        let handle = thread::Builder::new()
            .name("cbx-gnome-bridge-watch".to_owned())
            .spawn(move || {
                for msg_res in stream {
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(msg) = msg_res else {
                        break;
                    };
                    if let Ok((generation,)) = msg.body().deserialize::<(u64,)>()
                        && let Ok(mimes) = gnome_bridge_list_mimes()
                    {
                        on_change(generation, mimes);
                    }
                }
                if let Ok(mut slot) = worker_conn.lock() {
                    let _ = slot.take();
                }
            })
            .map_err(|err| {
                PlatformError::clipboard(format!("spawn GNOME bridge watcher failed: {err}"))
            })?;

        Ok(GnomeBridgeWatcherHandle {
            stop_flag,
            conn: conn_slot,
            worker: Mutex::new(Some(handle)),
        })
    }
}

#[cfg(test)]
mod tests {
    use cbx_domain::{CapturedNativeFormat, ClipboardSensitivity, OsKind};
    use cbx_platform_shared::{
        LINUX_KDE_PASSWORD_MANAGER_HINT_TARGET, LINUX_KDE_PASSWORD_MANAGER_HINT_VALUE,
    };
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn counterexample_protocol_version_gate_rejects_unauthenticated_v1_bridge() {
        assert!(!is_gnome_bridge_protocol_compatible(None));
        assert!(!is_gnome_bridge_protocol_compatible(Some(0)));
        assert!(!is_gnome_bridge_protocol_compatible(Some(1)));
        assert!(is_gnome_bridge_protocol_compatible(Some(2)));
        assert!(is_gnome_bridge_protocol_compatible(Some(3)));
    }

    #[test]
    fn counterexample_gnome_active_window_mapping_handles_missing_names_and_own_process() {
        let firefox = GnomeActiveWindowRecord {
            app_name: "Firefox".to_owned(),
            wm_class: "firefox".to_owned(),
            title: "ClipboardX Issues\u{0007}".to_owned(),
            is_fullscreen: false,
            pid: 4242,
        };
        let info = map_gnome_active_window(&firefox);
        assert_eq!(info.app_name.as_deref(), Some("Firefox"));
        assert_eq!(info.app_id.as_deref(), Some("firefox"));
        assert_eq!(info.window_title.as_deref(), Some("ClipboardX Issues"));
        assert!(!is_own_clipboardx_window(&firefox, 9999));

        let fallback = GnomeActiveWindowRecord {
            app_name: "   ".to_owned(),
            wm_class: "org.wezfurlong.wezterm".to_owned(),
            title: "".to_owned(),
            is_fullscreen: true,
            pid: 1001,
        };
        let fallback_info = map_gnome_active_window(&fallback);
        assert_eq!(
            fallback_info.app_name.as_deref(),
            Some("org.wezfurlong.wezterm")
        );
        assert_eq!(
            fallback_info.app_id.as_deref(),
            Some("org.wezfurlong.wezterm")
        );
        assert_eq!(fallback_info.window_title, None);

        let own_by_pid = GnomeActiveWindowRecord {
            app_name: "Unknown".to_owned(),
            wm_class: "unknown".to_owned(),
            title: "Panel".to_owned(),
            is_fullscreen: false,
            pid: 7777,
        };
        assert!(is_own_clipboardx_window(&own_by_pid, 7777));

        let own_by_class = GnomeActiveWindowRecord {
            app_name: String::new(),
            wm_class: "io.github.gxszone.ClipboardX".to_owned(),
            title: String::new(),
            is_fullscreen: false,
            pid: 0,
        };
        assert!(is_own_clipboardx_window(&own_by_class, 9999));
    }

    #[test]
    fn counterexample_gnome_selection_payload_preserves_multi_mime_and_confidential_hint() {
        let rich = ClipboardWriteBatch {
            primary: ClipboardPayload::RichText {
                plain: "hello terminal".to_owned(),
                html: Some("<b>hello terminal</b>".to_owned()),
                rtf: Some("{\\rtf1 hello}".to_owned()),
            },
            native_formats: vec![CapturedNativeFormat {
                os_kind: OsKind::Linux,
                format_name: "application/x-custom-note".to_owned(),
                bytes: b"custom".to_vec(),
            }],
            sensitivity: ClipboardSensitivity::Confidential,
            staged_file_paths: vec!["/tmp/report.pdf".to_owned()],
        };
        let built = build_gnome_bridge_selection_payload(&rich);
        assert_eq!(built.primary_mime, "text/plain;charset=utf-8");
        assert!(built.confidential);
        assert!(
            built
                .entries
                .iter()
                .any(|(m, b)| m == "text/plain;charset=utf-8" && b == b"hello terminal")
        );
        assert!(built.entries.iter().any(|(m, _)| m == "text/html"));
        assert!(built.entries.iter().any(|(m, _)| m == "text/rtf"));
        assert!(built.entries.iter().any(|(m, _)| m == "text/uri-list"));
        assert!(
            built
                .entries
                .iter()
                .any(|(m, _)| m == "application/x-custom-note")
        );
        assert!(built.entries.iter().any(|(m, b)| {
            m == LINUX_KDE_PASSWORD_MANAGER_HINT_TARGET
                && b.as_slice() == LINUX_KDE_PASSWORD_MANAGER_HINT_VALUE
        }));

        let html_only = ClipboardWriteBatch {
            primary: ClipboardPayload::RichText {
                plain: String::new(),
                html: Some("<p>rich</p>".to_owned()),
                rtf: None,
            },
            native_formats: Vec::new(),
            sensitivity: ClipboardSensitivity::Standard,
            staged_file_paths: Vec::new(),
        };
        let built_html = build_gnome_bridge_selection_payload(&html_only);
        assert_eq!(built_html.primary_mime, "text/html");
        assert!(!built_html.confidential);
        assert!(
            !built_html
                .entries
                .iter()
                .any(|(m, _)| m == LINUX_KDE_PASSWORD_MANAGER_HINT_TARGET)
        );
    }

    #[test]
    fn counterexample_running_apps_filter_strips_clipboardx_and_deduplicates_case_insensitively() {
        let apps = filter_gnome_running_apps(vec![
            "ClipboardX".to_owned(),
            "io.github.gxszone.ClipboardX".to_owned(),
            "Firefox".to_owned(),
            "firefox".to_owned(),
            "  Alacritty \n".to_owned(),
            "".to_owned(),
        ]);
        assert_eq!(apps, vec!["Alacritty".to_owned(), "Firefox".to_owned()]);
    }

    proptest! {
        #[test]
        fn property_mime_sanitizer_bounds_count_strips_controls_and_deduplicates(
            items in prop::collection::vec(".*", 0..320)
        ) {
            let clean = sanitize_gnome_mime_list(items);
            prop_assert!(clean.len() <= MAX_SANITARY_MIME_COUNT);
            let mut seen = HashSet::new();
            for mime in &clean {
                prop_assert!(!mime.is_empty());
                prop_assert!(mime.len() <= MAX_SANITARY_MIME_LEN);
                prop_assert!(mime.bytes().all(|b| b >= 0x20 && b != 0x7f));
                prop_assert!(seen.insert(mime.as_str()));
            }
        }
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn counterexample_gnome_bridge_connection_has_bounded_dbus_method_timeout() {
        // On a real session bus, the bridge worker's connection must carry an explicit method
        // timeout so a hung extension cannot block the single RPC thread forever.
        let Some(conn) = super::linux_imp::build_bounded_bridge_connection() else {
            // No session bus in this environment (e.g. plain `cargo test`); nothing to assert.
            return;
        };
        assert_eq!(
            conn.method_timeout(),
            Some(super::linux_imp::BRIDGE_DBUS_METHOD_TIMEOUT)
        );
        assert!(
            conn.method_timeout()
                .is_some_and(|t| t <= std::time::Duration::from_secs(5))
        );
    }
}
