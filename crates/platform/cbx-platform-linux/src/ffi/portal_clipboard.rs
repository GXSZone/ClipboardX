//! Pure-Rust `zbus` XDG Desktop Portal `org.freedesktop.portal.Clipboard` fallback session.
//!
//! Provides an extension-free Wayland clipboard fallback on compositors that omit
//! `ext-data-control-v1` / `zwlr-data-control-v1` (such as GNOME Mutter) by attaching
//! `org.freedesktop.portal.Clipboard` to a persistent `org.freedesktop.portal.RemoteDesktop`
//! session (`RequestClipboard` -> `Start` with `persist_mode = 2` and `restore_token`).
//!
//! Because attaching a RemoteDesktop portal session triggers a desktop consent prompt and
//! displays a compositor-managed status indicator, activation is opt-in (either via an explicit
//! `CLIPBOARDX_WAYLAND_PORTAL_CLIPBOARD=1` flag or a previously persisted `restore_token`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use super::portal_remote_desktop::{read_portal_restore_token_at, write_portal_restore_token_at};

/// Environment variable explicitly enabling or disabling the XDG Portal Clipboard fallback.
pub const PORTAL_CLIPBOARD_OPT_IN_ENV: &str = "CLIPBOARDX_WAYLAND_PORTAL_CLIPBOARD";

const PORTAL_CLIPBOARD_TOKEN_FILENAME: &str = "portal_clipboard.token";
const MAX_PORTAL_MIME_COUNT: usize = 256;
const MAX_PORTAL_MIME_LEN: usize = 256;

/// Parsed payload from `org.freedesktop.portal.Clipboard::SelectionOwnerChanged`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortalSelectionOwnerEvent {
    pub mime_types: Vec<String>,
    pub session_is_owner: bool,
}

/// Evaluates whether the optional XDG Portal Clipboard fallback should be attempted automatically.
///
/// Explicit falsy overrides (`0`/`false`/`no`/`off`) always disable it; explicit truthy overrides
/// (`1`/`true`/`yes`/`on`) enable interactive consent; otherwise an existing persisted
/// `restore_token` allows silent session resumption without surprising prompts.
pub fn is_portal_clipboard_opt_in_enabled(env_val: Option<&str>, has_saved_token: bool) -> bool {
    if let Some(raw) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
        if raw == "0"
            || raw.eq_ignore_ascii_case("false")
            || raw.eq_ignore_ascii_case("no")
            || raw.eq_ignore_ascii_case("off")
        {
            return false;
        }
        if raw == "1"
            || raw.eq_ignore_ascii_case("true")
            || raw.eq_ignore_ascii_case("yes")
            || raw.eq_ignore_ascii_case("on")
        {
            return true;
        }
    }
    has_saved_token
}

/// Resolves the private token file storing the `RemoteDesktop` + `Clipboard` `restore_token`
/// (`$XDG_STATE_HOME/clipboardx/portal_clipboard.token` or
/// `$HOME/.local/state/clipboardx/portal_clipboard.token`).
pub fn resolve_portal_clipboard_token_path_from_env(
    xdg_state_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(state_home) = xdg_state_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(state_home)
                .join("clipboardx")
                .join(PORTAL_CLIPBOARD_TOKEN_FILENAME),
        );
    }
    let home_dir = home.map(str::trim).filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home_dir)
            .join(".local")
            .join("state")
            .join("clipboardx")
            .join(PORTAL_CLIPBOARD_TOKEN_FILENAME),
    )
}

/// Resolves the active user's portal clipboard restore-token path from process environment.
pub fn default_portal_clipboard_token_path() -> Option<PathBuf> {
    let xdg_state = std::env::var("XDG_STATE_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_portal_clipboard_token_path_from_env(xdg_state.as_deref(), home.as_deref())
}

/// Reads a previously saved portal clipboard restore token from `path` (`0o600` private file).
pub fn read_portal_clipboard_token_at(path: &Path) -> Option<String> {
    read_portal_restore_token_at(path)
}

/// Persists a portal clipboard restore token to `path` with strict `0o600` permissions.
pub fn write_portal_clipboard_token_at(path: &Path, token: &str) -> std::io::Result<()> {
    write_portal_restore_token_at(path, token)
}

/// Sanitizes MIME lists from `SelectionOwnerChanged`, stripping control characters, rejecting
/// empty/oversized entries, deduplicating, and capping total entries to prevent abuse.
pub fn sanitize_portal_clipboard_mimes(raw: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(raw.len().min(MAX_PORTAL_MIME_COUNT));
    for item in raw {
        let trimmed = item.trim();
        if trimmed.is_empty()
            || trimmed.len() > MAX_PORTAL_MIME_LEN
            || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            continue;
        }
        if seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
            if out.len() >= MAX_PORTAL_MIME_COUNT {
                break;
            }
        }
    }
    out
}

/// Intermediate representation of the two wire encodings used by `xdg-desktop-portal`
/// implementations for `SelectionOwnerChanged`'s `mime_types` variant:
/// - Standard XDG spec: `as` (`DirectArray`)
/// - Legacy `xdg-desktop-portal-gnome` quirk: `(as)` (`WrappedTuple`)
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PortalMimeTypesWireShape {
    DirectArray(Vec<String>),
    WrappedTuple(Vec<String>),
}

/// Normalizes either standard `as` or legacy GNOME `(as)` `SelectionOwnerChanged` payloads
/// together with the optional `session_is_owner` boolean into a [`PortalSelectionOwnerEvent`].
pub fn normalize_portal_owner_changed_event(
    wire_mimes: Option<PortalMimeTypesWireShape>,
    session_is_owner: Option<bool>,
) -> PortalSelectionOwnerEvent {
    let raw_mimes = match wire_mimes {
        Some(PortalMimeTypesWireShape::DirectArray(v))
        | Some(PortalMimeTypesWireShape::WrappedTuple(v)) => v,
        None => Vec::new(),
    };
    PortalSelectionOwnerEvent {
        mime_types: sanitize_portal_clipboard_mimes(raw_mimes),
        session_is_owner: session_is_owner.unwrap_or(false),
    }
}

#[cfg(target_os = "linux")]
pub(crate) use linux_imp::{
    PortalClipboardWatcherHandle, is_portal_clipboard_fallback_allowed, portal_clipboard_clear,
    portal_clipboard_list_mimes, portal_clipboard_read_mime, portal_clipboard_write_batch,
    spawn_portal_clipboard_watcher,
};

#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(dead_code, reason = "Consumed by Linux Portal Clipboard pipe I/O")
)]
fn poll_with_eintr_retry(
    deadline: std::time::Instant,
    mut run_poll_ms: impl FnMut(i32) -> std::io::Result<Option<i16>>,
) -> std::io::Result<i16> {
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "portal clipboard pipe I/O timed out",
            ));
        }
        let rem_ms = i32::try_from(remaining.as_millis().min(i32::MAX as u128))
            .unwrap_or(500)
            .max(1);
        match run_poll_ms(rem_ms) {
            Ok(Some(revents)) => return Ok(revents),
            Ok(None) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "portal clipboard pipe I/O timed out",
                ));
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_imp {
    use std::collections::HashMap;
    use std::ffi::{c_int, c_ulong};
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::fd::{AsRawFd, OwnedFd, RawFd};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use cbx_domain::{ClipboardWriteBatch, PlatformError};
    use cbx_platform_shared::trim_utf8_bytes_to_char_boundary;
    use zbus::blocking::{Connection, MessageIterator, Proxy};
    use zbus::message::Type as MessageType;
    use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

    use super::{
        PORTAL_CLIPBOARD_OPT_IN_ENV, PortalMimeTypesWireShape, PortalSelectionOwnerEvent,
        default_portal_clipboard_token_path, is_portal_clipboard_opt_in_enabled,
        normalize_portal_owner_changed_event, read_portal_clipboard_token_at,
        write_portal_clipboard_token_at,
    };
    use crate::ffi::dbus::{has_live_dbus_session_bus, probe_portal_clipboard};
    use crate::ffi::portal::{
        CREATE_SESSION_TIMEOUT, PORTAL_DEST, PORTAL_OBJECT_PATH, PORTAL_REQUEST_IFACE,
        PORTAL_SESSION_IFACE, close_portal_object_best_effort, extract_session_handle,
        next_portal_token, register_portal_app_id_best_effort, subscribe_portal_signals,
        wait_for_portal_response,
    };
    use crate::ffi::wayland_mime::build_wayland_source_batch_mime_entries;
    use crate::ffi::wayland_wire::index_mime_entries;

    const PORTAL_REMOTE_DESKTOP_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
    const PORTAL_CLIPBOARD_IFACE: &str = "org.freedesktop.portal.Clipboard";
    const REMOTE_DESKTOP_PERSIST_UNTIL_REVOKED: u32 = 2;
    const PORTAL_START_TIMEOUT: Duration = Duration::from_secs(90);
    const PORTAL_PIPE_IO_TIMEOUT: Duration = Duration::from_millis(1200);

    const F_GETFL: c_int = 3;
    const F_SETFL: c_int = 4;
    const O_NONBLOCK: c_int = 0x800;
    const POLLIN: i16 = 0x0001;
    const POLLOUT: i16 = 0x0004;
    const POLLERR: i16 = 0x0008;
    const POLLHUP: i16 = 0x0010;

    #[repr(C)]
    struct PollFd {
        fd: c_int,
        events: i16,
        revents: i16,
    }

    unsafe extern "C" {
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    }

    fn set_fd_nonblocking(fd: RawFd) {
        // SAFETY: `F_GETFL` / `F_SETFL` operate only on an open file descriptor owned by `File`.
        unsafe {
            let flags = fcntl(fd, F_GETFL);
            if flags >= 0 {
                let _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK);
            }
        }
    }

    fn poll_fd(fd: RawFd, events: i16, timeout: Duration) -> io::Result<i16> {
        let deadline = Instant::now() + timeout;
        super::poll_with_eintr_retry(deadline, |rem_ms| {
            let mut pfd = PollFd {
                fd,
                events,
                revents: 0,
            };
            // SAFETY: `pfd` is a valid stack `PollFd` pointer with `nfds == 1`.
            let rc = unsafe { poll(&mut pfd, 1, rem_ms) };
            if rc < 0 {
                Err(io::Error::last_os_error())
            } else if rc == 0 {
                Ok(None)
            } else {
                Ok(Some(pfd.revents))
            }
        })
    }

    fn read_bounded_from_pipe(owned_fd: OwnedFd, max_bytes: usize, mime: &str) -> Option<Vec<u8>> {
        let mut file = File::from(owned_fd);
        let raw_fd = file.as_raw_fd();
        set_fd_nonblocking(raw_fd);

        let deadline = Instant::now() + PORTAL_PIPE_IO_TIMEOUT;
        let mut out = Vec::new();
        let mut chunk = [0u8; 8192];
        // A payload is complete only after EOF or when `max_bytes` was reached. Hitting the
        // deadline mid-stream must not return a truncated prefix as a complete clipboard item.
        let mut saw_eof = false;
        let mut reached_cap = false;

        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            match file.read(&mut chunk) {
                Ok(0) => {
                    saw_eof = true;
                    break;
                }
                Ok(n) => {
                    let take = n.min(max_bytes.saturating_sub(out.len()));
                    out.extend_from_slice(&chunk[..take]);
                    if out.len() >= max_bytes {
                        reached_cap = true;
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    match poll_fd(raw_fd, POLLIN, remaining) {
                        Ok(revents) if (revents & (POLLIN | POLLHUP)) != 0 => {}
                        _ => break,
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        if !saw_eof && !reached_cap {
            return None;
        }
        if out.is_empty() {
            return None;
        }
        if mime.starts_with("text/") || mime == "UTF8_STRING" {
            trim_utf8_bytes_to_char_boundary(&mut out);
        }
        Some(out)
    }

    fn write_all_to_pipe(owned_fd: OwnedFd, payload: &[u8]) -> bool {
        let mut file = File::from(owned_fd);
        let raw_fd = file.as_raw_fd();
        set_fd_nonblocking(raw_fd);

        let deadline = Instant::now() + PORTAL_PIPE_IO_TIMEOUT;
        let mut written = 0usize;
        while written < payload.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            match file.write(&payload[written..]) {
                Ok(0) => return false,
                Ok(n) => written = written.saturating_add(n),
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => {
                    match poll_fd(raw_fd, POLLOUT, remaining) {
                        Ok(revents) if (revents & POLLOUT) != 0 && (revents & POLLERR) == 0 => {}
                        _ => return false,
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return false,
            }
        }
        true
    }

    fn extract_string_result(results: &HashMap<String, OwnedValue>, key: &str) -> Option<String> {
        let raw = results.get(key)?;
        let val = Value::from(raw.try_clone().ok()?);
        if let Value::Str(s) = val {
            let text = s.as_str().trim();
            if !text.is_empty() {
                return Some(text.to_owned());
            }
        }
        None
    }

    fn extract_bool_result(results: &HashMap<String, OwnedValue>, key: &str) -> Option<bool> {
        let raw = results.get(key)?;
        let val = Value::from(raw.try_clone().ok()?);
        match val {
            Value::Bool(b) => Some(b),
            _ => None,
        }
    }

    fn extract_string_array_from_value(val: &Value<'_>) -> Option<Vec<String>> {
        if let Value::Array(arr) = val {
            let mut mimes = Vec::with_capacity(arr.len());
            for item in arr.iter() {
                if let Value::Str(s) = item {
                    mimes.push(s.as_str().to_owned());
                }
            }
            return Some(mimes);
        }
        None
    }

    fn parse_selection_owner_changed_map(
        options: &HashMap<String, OwnedValue>,
    ) -> PortalSelectionOwnerEvent {
        let session_is_owner = extract_bool_result(options, "session_is_owner");
        let wire_mimes = options.get("mime_types").and_then(|raw| {
            let val = Value::from(raw.try_clone().ok()?);
            if let Some(arr) = extract_string_array_from_value(&val) {
                return Some(PortalMimeTypesWireShape::DirectArray(arr));
            }
            if let Value::Structure(structure) = val
                && let Some(first) = structure.fields().first()
                && let Some(arr) = extract_string_array_from_value(first)
            {
                return Some(PortalMimeTypesWireShape::WrappedTuple(arr));
            }
            None
        });
        normalize_portal_owner_changed_event(wire_mimes, session_is_owner)
    }

    struct ActivePortalClipboardSession {
        conn: Connection,
        session_path: String,
        latest_mimes: Arc<Mutex<Vec<String>>>,
        served_offer: Arc<Mutex<HashMap<String, Vec<u8>>>>,
    }

    impl ActivePortalClipboardSession {
        fn close_best_effort(&self) {
            close_portal_object_best_effort(&self.conn, &self.session_path, PORTAL_SESSION_IFACE);
            let _ = self.conn.clone().close();
        }
    }

    static ACTIVE_SESSION: OnceLock<Mutex<Option<Arc<ActivePortalClipboardSession>>>> =
        OnceLock::new();

    fn session_slot() -> &'static Mutex<Option<Arc<ActivePortalClipboardSession>>> {
        ACTIVE_SESSION.get_or_init(|| Mutex::new(None))
    }

    fn current_session() -> Option<Arc<ActivePortalClipboardSession>> {
        session_slot().lock().ok().and_then(|g| g.clone())
    }

    /// Returns `true` when `org.freedesktop.portal.Clipboard` is available on D-Bus AND the user
    /// either opted in via environment variable or already persisted a consent `restore_token`.
    pub(crate) fn is_portal_clipboard_fallback_allowed() -> bool {
        if !has_live_dbus_session_bus() || !probe_portal_clipboard() {
            return false;
        }
        let env_val = std::env::var(PORTAL_CLIPBOARD_OPT_IN_ENV).ok();
        let has_saved_token = default_portal_clipboard_token_path()
            .as_deref()
            .and_then(read_portal_clipboard_token_at)
            .is_some();
        is_portal_clipboard_opt_in_enabled(env_val.as_deref(), has_saved_token)
    }

    fn create_portal_clipboard_session(
        conn: &Connection,
        rd_proxy: &Proxy<'_>,
        sig_iter: &mut MessageIterator,
        stop_never: &AtomicBool,
    ) -> Result<String, PlatformError> {
        let create_token = next_portal_token("cbx_clip_create");
        let session_token = next_portal_token("cbx_clip_sess");
        let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
        create_opts.insert("handle_token", Value::from(create_token.as_str()));
        create_opts.insert("session_handle_token", Value::from(session_token.as_str()));

        let create_req_path = rd_proxy
            .call::<_, _, OwnedObjectPath>("CreateSession", &(create_opts,))
            .map_err(|err| {
                PlatformError::clipboard(format!("Portal Clipboard CreateSession failed: {err}"))
            })?;

        let session_path = match wait_for_portal_response(
            conn,
            sig_iter,
            create_req_path.as_str(),
            stop_never,
            CREATE_SESSION_TIMEOUT,
        ) {
            Ok((0, results)) => extract_session_handle(&results).ok_or_else(|| {
                PlatformError::clipboard(
                    "Portal Clipboard CreateSession returned empty session_handle".to_owned(),
                )
            })?,
            Ok((code, _)) => {
                return Err(PlatformError::clipboard(format!(
                    "Portal Clipboard CreateSession rejected (code {code})"
                )));
            }
            Err(err) => return Err(PlatformError::clipboard(err)),
        };
        Ok(session_path)
    }

    fn subscribe_portal_clipboard_signals(
        conn: &Connection,
        session_path: &str,
    ) -> Result<MessageIterator, PlatformError> {
        let clip_rule = zbus::MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PORTAL_CLIPBOARD_IFACE)
            .and_then(|b| b.sender(PORTAL_DEST))
            .and_then(|b| b.path(PORTAL_OBJECT_PATH))
            .map(|b| b.build())
            .map_err(|err| {
                close_portal_object_best_effort(conn, session_path, PORTAL_SESSION_IFACE);
                PlatformError::clipboard(format!("Portal Clipboard match rule failed: {err}"))
            })?;
        MessageIterator::for_match_rule(clip_rule, conn, Some(64)).map_err(|err| {
            close_portal_object_best_effort(conn, session_path, PORTAL_SESSION_IFACE);
            PlatformError::clipboard(format!("Portal Clipboard signal stream failed: {err}"))
        })
    }

    fn establish_portal_clipboard_session(
        allow_saved_token: bool,
    ) -> Result<(Arc<ActivePortalClipboardSession>, MessageIterator), PlatformError> {
        if !has_live_dbus_session_bus() {
            return Err(PlatformError::unsupported(
                "D-Bus session bus unavailable for Portal Clipboard".to_owned(),
            ));
        }

        let conn = Connection::session().map_err(|err| {
            PlatformError::unsupported(format!("Portal Clipboard D-Bus connect failed: {err}"))
        })?;
        let _ = register_portal_app_id_best_effort(&conn);

        let rd_proxy = Proxy::new(
            &conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_REMOTE_DESKTOP_IFACE,
        )
        .map_err(|err| PlatformError::unsupported(format!("RemoteDesktop proxy failed: {err}")))?;
        let clip_proxy = Proxy::new(
            &conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_CLIPBOARD_IFACE,
        )
        .map_err(|err| PlatformError::unsupported(format!("Clipboard proxy failed: {err}")))?;

        let clip_ver: u32 = clip_proxy.get_property("version").map_err(|err| {
            PlatformError::unsupported(format!("Portal Clipboard unavailable: {err}"))
        })?;
        if clip_ver < 1 {
            return Err(PlatformError::unsupported(
                "Portal Clipboard reported version 0".to_owned(),
            ));
        }

        let stop_never = AtomicBool::new(false);
        let mut sig_iter =
            subscribe_portal_signals(&conn, PORTAL_REQUEST_IFACE).map_err(|err| {
                PlatformError::clipboard(format!(
                    "Portal Clipboard signal subscription failed: {err}"
                ))
            })?;

        let session_path =
            create_portal_clipboard_session(&conn, &rd_proxy, &mut sig_iter, &stop_never)?;

        let Ok(session_obj) = ObjectPath::try_from(session_path.as_str()) else {
            close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
            return Err(PlatformError::clipboard(
                "invalid Portal Clipboard session handle".to_owned(),
            ));
        };

        let token_path = default_portal_clipboard_token_path();
        let saved_token = if allow_saved_token {
            token_path
                .as_deref()
                .and_then(read_portal_clipboard_token_at)
        } else {
            None
        };

        let select_token = next_portal_token("cbx_clip_select");
        let mut select_opts: HashMap<&str, Value<'_>> = HashMap::new();
        select_opts.insert("handle_token", Value::from(select_token.as_str()));
        select_opts.insert("types", Value::from(0u32));
        select_opts.insert(
            "persist_mode",
            Value::from(REMOTE_DESKTOP_PERSIST_UNTIL_REVOKED),
        );
        if let Some(ref tok) = saved_token {
            select_opts.insert("restore_token", Value::from(tok.as_str()));
        }

        let select_req_path = match rd_proxy
            .call::<_, _, OwnedObjectPath>("SelectDevices", &(session_obj.clone(), select_opts))
        {
            Ok(path) => path,
            Err(err) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                return Err(PlatformError::clipboard(format!(
                    "Portal SelectDevices failed: {err}"
                )));
            }
        };
        match wait_for_portal_response(
            &conn,
            &mut sig_iter,
            select_req_path.as_str(),
            &stop_never,
            CREATE_SESSION_TIMEOUT,
        ) {
            Ok((0, _)) => {}
            Ok((code, _)) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                return Err(PlatformError::unsupported(format!(
                    "Portal SelectDevices declined or failed (code {code})"
                )));
            }
            Err(reason) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                return Err(PlatformError::clipboard(reason));
            }
        }

        let req_clip_opts: HashMap<&str, Value<'_>> = HashMap::new();
        if let Err(err) =
            clip_proxy.call::<_, _, ()>("RequestClipboard", &(session_obj.clone(), req_clip_opts))
        {
            close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
            return Err(PlatformError::unsupported(format!(
                "Portal RequestClipboard failed: {err}"
            )));
        }

        // Subscribe to `SelectionOwnerChanged` / `SelectionTransfer` BEFORE calling `Start()` so
        // initial selection signals emitted by xdg-desktop-portal during session start are buffered.
        let clip_stream = subscribe_portal_clipboard_signals(&conn, &session_path)?;

        let start_token = next_portal_token("cbx_clip_start");
        let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
        start_opts.insert("handle_token", Value::from(start_token.as_str()));

        let start_req_path = match rd_proxy
            .call::<_, _, OwnedObjectPath>("Start", &(session_obj.clone(), "", start_opts))
        {
            Ok(p) => p,
            Err(err) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                return Err(PlatformError::clipboard(format!(
                    "Portal Clipboard Start failed: {err}"
                )));
            }
        };

        let start_results = match wait_for_portal_response(
            &conn,
            &mut sig_iter,
            start_req_path.as_str(),
            &stop_never,
            PORTAL_START_TIMEOUT,
        ) {
            Ok((0, results)) => results,
            Ok((code, _)) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                if saved_token.is_some() && code != 1 {
                    if let Some(ref p) = token_path {
                        let _ = std::fs::remove_file(p);
                    }
                    return establish_portal_clipboard_session(false);
                }
                return Err(PlatformError::unsupported(format!(
                    "Portal Clipboard session declined or failed (code {code})"
                )));
            }
            Err(reason) => {
                close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                return Err(PlatformError::clipboard(reason));
            }
        };
        drop(sig_iter);

        if !extract_bool_result(&start_results, "clipboard_enabled").unwrap_or(false) {
            close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
            return Err(PlatformError::unsupported(
                "Portal session started without clipboard_enabled permission".to_owned(),
            ));
        }

        if let (Some(path), Some(new_token)) = (
            token_path.as_deref(),
            extract_string_result(&start_results, "restore_token"),
        ) {
            let _ = write_portal_clipboard_token_at(path, &new_token);
        }

        Ok((
            Arc::new(ActivePortalClipboardSession {
                conn,
                session_path,
                latest_mimes: Arc::new(Mutex::new(Vec::new())),
                served_offer: Arc::new(Mutex::new(HashMap::new())),
            }),
            clip_stream,
        ))
    }

    pub(crate) fn portal_clipboard_list_mimes() -> Result<Vec<String>, PlatformError> {
        let Some(session) = current_session() else {
            return Err(PlatformError::unsupported(
                "Portal Clipboard session is not active".to_owned(),
            ));
        };
        let mimes = session
            .latest_mimes
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default();
        Ok(mimes)
    }

    pub(crate) fn portal_clipboard_read_mime(mime: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let session = current_session()?;
        let session_obj = ObjectPath::try_from(session.session_path.as_str()).ok()?;
        let proxy = Proxy::new(
            &session.conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_CLIPBOARD_IFACE,
        )
        .ok()?;
        let zbus_fd: zbus::zvariant::OwnedFd =
            proxy.call("SelectionRead", &(session_obj, mime)).ok()?;
        let std_fd = OwnedFd::from(zbus_fd);
        read_bounded_from_pipe(std_fd, max_bytes, mime)
    }

    pub(crate) fn portal_clipboard_write_batch(
        batch: &ClipboardWriteBatch,
    ) -> Result<(), PlatformError> {
        let Some(session) = current_session() else {
            return Err(PlatformError::unsupported(
                "Portal Clipboard session is not active".to_owned(),
            ));
        };
        let entries = build_wayland_source_batch_mime_entries(batch);
        let (mime_list, indexed) = index_mime_entries(entries);
        if let Ok(mut guard) = session.served_offer.lock() {
            *guard = indexed;
        }
        let session_obj = ObjectPath::try_from(session.session_path.as_str()).map_err(|_| {
            PlatformError::clipboard("invalid Portal Clipboard session path".to_owned())
        })?;
        let proxy = Proxy::new(
            &session.conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_CLIPBOARD_IFACE,
        )
        .map_err(|err| PlatformError::clipboard(format!("Portal Clipboard proxy failed: {err}")))?;

        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("mime_types", Value::from(mime_list));
        proxy
            .call::<_, _, ()>("SetSelection", &(session_obj, opts))
            .map_err(|err| PlatformError::clipboard(format!("Portal SetSelection failed: {err}")))
    }

    pub(crate) fn portal_clipboard_clear() -> Result<(), PlatformError> {
        let Some(session) = current_session() else {
            return Err(PlatformError::unsupported(
                "Portal Clipboard session is not active".to_owned(),
            ));
        };
        if let Ok(mut guard) = session.served_offer.lock() {
            guard.clear();
        }
        let session_obj = ObjectPath::try_from(session.session_path.as_str()).map_err(|_| {
            PlatformError::clipboard("invalid Portal Clipboard session path".to_owned())
        })?;
        let proxy = Proxy::new(
            &session.conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_CLIPBOARD_IFACE,
        )
        .map_err(|err| PlatformError::clipboard(format!("Portal Clipboard proxy failed: {err}")))?;

        let empty: Vec<String> = Vec::new();
        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
        opts.insert("mime_types", Value::from(empty));
        proxy
            .call::<_, _, ()>("SetSelection", &(session_obj, opts))
            .map_err(|err| {
                PlatformError::clipboard(format!("Portal SetSelection clear failed: {err}"))
            })
    }

    fn service_selection_transfer(session: &ActivePortalClipboardSession, mime: &str, serial: u32) {
        let payload = session
            .served_offer
            .lock()
            .ok()
            .and_then(|map| map.get(mime).cloned());
        let Ok(session_obj) = ObjectPath::try_from(session.session_path.as_str()) else {
            return;
        };
        let Ok(proxy) = Proxy::new(
            &session.conn,
            PORTAL_DEST,
            PORTAL_OBJECT_PATH,
            PORTAL_CLIPBOARD_IFACE,
        ) else {
            return;
        };
        let Some(bytes) = payload else {
            let _ = proxy.call::<_, _, ()>("SelectionWriteDone", &(session_obj, serial, false));
            return;
        };
        let ok = match proxy
            .call::<_, _, zbus::zvariant::OwnedFd>("SelectionWrite", &(session_obj.clone(), serial))
        {
            Ok(zbus_fd) => write_all_to_pipe(OwnedFd::from(zbus_fd), &bytes),
            Err(_) => false,
        };
        let _ = proxy.call::<_, _, ()>("SelectionWriteDone", &(session_obj, serial, ok));
    }

    /// Active background `org.freedesktop.portal.Clipboard` session & signal loop handle.
    pub(crate) struct PortalClipboardWatcherHandle {
        stop_flag: Arc<AtomicBool>,
        session: Arc<ActivePortalClipboardSession>,
        worker: Mutex<Option<JoinHandle<()>>>,
    }

    impl PortalClipboardWatcherHandle {
        pub(crate) fn stop(&self) {
            self.stop_flag.store(true, Ordering::Release);
            if let Ok(mut slot) = session_slot().lock()
                && slot
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &self.session))
            {
                *slot = None;
            }
            self.session.close_best_effort();
            if let Ok(mut slot) = self.worker.lock()
                && let Some(handle) = slot.take()
                && handle.thread().id() != thread::current().id()
            {
                let _ = handle.join();
            }
        }
    }

    impl Drop for PortalClipboardWatcherHandle {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub(crate) fn spawn_portal_clipboard_watcher<F>(
        mut on_change: F,
    ) -> Result<PortalClipboardWatcherHandle, PlatformError>
    where
        F: FnMut(PortalSelectionOwnerEvent) + Send + 'static,
    {
        if !is_portal_clipboard_fallback_allowed() {
            return Err(PlatformError::unsupported(
                "Portal Clipboard fallback not opted-in or unavailable".to_owned(),
            ));
        }

        let (session, stream) = establish_portal_clipboard_session(true)?;

        if let Ok(mut slot) = session_slot().lock()
            && let Some(prev) = slot.replace(Arc::clone(&session))
        {
            prev.close_best_effort();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop_flag);
        let worker_session = Arc::clone(&session);

        let handle = thread::Builder::new()
            .name("cbx-portal-clipboard".to_owned())
            .spawn(move || {
                for msg_res in stream {
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(msg) = msg_res else {
                        break;
                    };
                    let member = msg.header().member().map(|m| m.as_str().to_owned());
                    match member.as_deref() {
                        Some("SelectionOwnerChanged") => {
                            if let Ok((sess_path, options)) =
                                msg.body()
                                    .deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>()
                                && sess_path.as_str() == worker_session.session_path
                            {
                                let ev = parse_selection_owner_changed_map(&options);
                                if let Ok(mut m) = worker_session.latest_mimes.lock() {
                                    *m = ev.mime_types.clone();
                                }
                                on_change(ev);
                            }
                        }
                        Some("SelectionTransfer") => {
                            if let Ok((sess_path, mime, serial)) =
                                msg.body().deserialize::<(OwnedObjectPath, String, u32)>()
                                && sess_path.as_str() == worker_session.session_path
                            {
                                service_selection_transfer(&worker_session, &mime, serial);
                            }
                        }
                        _ => {}
                    }
                }
                if let Ok(mut slot) = session_slot().lock()
                    && slot
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &worker_session))
                {
                    *slot = None;
                }
            })
            .map_err(|err| {
                session.close_best_effort();
                if let Ok(mut slot) = session_slot().lock()
                    && slot
                        .as_ref()
                        .is_some_and(|active| Arc::ptr_eq(active, &session))
                {
                    *slot = None;
                }
                PlatformError::clipboard(format!("spawn Portal Clipboard worker failed: {err}"))
            })?;

        Ok(PortalClipboardWatcherHandle {
            stop_flag,
            session,
            worker: Mutex::new(Some(handle)),
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn counterexample_portal_owner_changed_handles_both_spec_array_and_gnome_wrapped_tuple() {
        let spec_ev = normalize_portal_owner_changed_event(
            Some(PortalMimeTypesWireShape::DirectArray(vec![
                "text/plain;charset=utf-8".to_owned(),
                "image/png".to_owned(),
                "text/plain;charset=utf-8".to_owned(),
                "bad\nmime".to_owned(),
            ])),
            Some(false),
        );
        assert_eq!(
            spec_ev.mime_types,
            vec![
                "text/plain;charset=utf-8".to_owned(),
                "image/png".to_owned(),
            ]
        );
        assert!(!spec_ev.session_is_owner);

        // Historical xdg-desktop-portal-gnome wrapped `mime_types` inside a single-field struct `(as)`.
        let gnome_quirk_ev = normalize_portal_owner_changed_event(
            Some(PortalMimeTypesWireShape::WrappedTuple(vec![
                "text/html".to_owned(),
                "text/plain".to_owned(),
            ])),
            Some(true),
        );
        assert_eq!(
            gnome_quirk_ev.mime_types,
            vec!["text/html".to_owned(), "text/plain".to_owned()]
        );
        assert!(gnome_quirk_ev.session_is_owner);

        let empty_ev = normalize_portal_owner_changed_event(None, None);
        assert!(empty_ev.mime_types.is_empty());
        assert!(!empty_ev.session_is_owner);
    }

    #[test]
    fn counterexample_portal_opt_in_respects_explicit_disable_over_saved_token() {
        assert!(!is_portal_clipboard_opt_in_enabled(None, false));
        assert!(is_portal_clipboard_opt_in_enabled(None, true));
        assert!(is_portal_clipboard_opt_in_enabled(Some("1"), false));
        assert!(is_portal_clipboard_opt_in_enabled(Some("true"), false));
        assert!(!is_portal_clipboard_opt_in_enabled(Some("0"), true));
        assert!(!is_portal_clipboard_opt_in_enabled(Some("false"), true));
        assert!(!is_portal_clipboard_opt_in_enabled(Some("off"), true));
    }

    #[test]
    fn counterexample_portal_clipboard_token_path_is_separate_from_remote_desktop_eis_token() {
        let p = resolve_portal_clipboard_token_path_from_env(None, Some("/home/bob")).unwrap();
        assert_eq!(
            p,
            PathBuf::from("/home/bob/.local/state/clipboardx/portal_clipboard.token")
        );
        let p_xdg =
            resolve_portal_clipboard_token_path_from_env(Some("/tmp/state"), Some("/home/bob"))
                .unwrap();
        assert_eq!(
            p_xdg,
            PathBuf::from("/tmp/state/clipboardx/portal_clipboard.token")
        );
    }

    #[test]
    fn counterexample_poll_with_eintr_retry_survives_signals_without_false_eof_truncation() {
        let mut attempts = 0usize;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        let res = poll_with_eintr_retry(deadline, |rem_ms| {
            assert!(rem_ms > 0);
            attempts += 1;
            if attempts < 3 {
                Err(std::io::Error::from(std::io::ErrorKind::Interrupted))
            } else {
                Ok(Some(0x0001))
            }
        });
        assert_eq!(res.ok(), Some(0x0001));
        assert_eq!(attempts, 3);

        let expired = std::time::Instant::now();
        let timeout_res = poll_with_eintr_retry(expired, |_| Ok(Some(1)));
        assert_eq!(
            timeout_res.err().map(|e| e.kind()),
            Some(std::io::ErrorKind::TimedOut)
        );
    }

    proptest! {
        #[test]
        fn property_portal_mime_sanitizer_enforces_bounds_and_control_char_hygiene(
            items in prop::collection::vec(".*", 0..320),
            wrapped in any::<bool>(),
            is_owner in proptest::option::of(any::<bool>()),
        ) {
            let wire = if wrapped {
                PortalMimeTypesWireShape::WrappedTuple(items)
            } else {
                PortalMimeTypesWireShape::DirectArray(items)
            };
            let ev = normalize_portal_owner_changed_event(Some(wire), is_owner);
            prop_assert_eq!(ev.session_is_owner, is_owner.unwrap_or(false));
            prop_assert!(ev.mime_types.len() <= MAX_PORTAL_MIME_COUNT);
            let mut seen = HashSet::new();
            for mime in &ev.mime_types {
                prop_assert!(!mime.is_empty());
                prop_assert!(mime.len() <= MAX_PORTAL_MIME_LEN);
                prop_assert!(mime.bytes().all(|b| b >= 0x20 && b != 0x7f));
                prop_assert!(seen.insert(mime.as_str()));
            }
        }
    }
}
