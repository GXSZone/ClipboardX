//! Cancellable D-Bus XDG Desktop Portal `org.freedesktop.portal.GlobalShortcuts` session
//! binding, `Activated`/`Deactivated` signal streaming, and partial-slot diagnostic reporting.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cbx_model::{HotkeyEventKind, PlatformError};
use cbx_plat_input::{
    HotkeyRegistrationIssue, HotkeyRegistrationIssueCallback, HotkeySubscription,
};
use crossbeam_channel::{Receiver, Sender};
use zbus::blocking::{Connection, MessageIterator, Proxy};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{
    PORTAL_SHORTCUT_ID_COMPACT, PORTAL_SHORTCUT_ID_PAUSE, PORTAL_SHORTCUT_ID_TOGGLE,
    evaluate_portal_bound_shortcuts, map_portal_shortcut_signal, sanitize_dbus_sender_token,
    to_xdg_portal_preferred_trigger,
};

const PORTAL_DEST: &str = "org.freedesktop.portal.Desktop";
const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_GLOBAL_SHORTCUTS_IFACE: &str = "org.freedesktop.portal.GlobalShortcuts";
const PORTAL_REQUEST_IFACE: &str = "org.freedesktop.portal.Request";
const PORTAL_SESSION_IFACE: &str = "org.freedesktop.portal.Session";

const CREATE_SESSION_TIMEOUT: Duration = Duration::from_secs(4);
const BIND_SHORTCUTS_TIMEOUT: Duration = Duration::from_secs(30);

static PORTAL_TOKEN_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_portal_token(prefix: &str) -> String {
    let seq = PORTAL_TOKEN_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("cbx_{prefix}_{}_{seq}", std::process::id())
}

fn expected_request_path(conn: &Connection, token: &str) -> Option<String> {
    let unique = conn.unique_name()?;
    let sender = sanitize_dbus_sender_token(unique.as_str());
    Some(format!(
        "/org/freedesktop/portal/desktop/request/{sender}/{token}"
    ))
}

fn close_portal_object_best_effort(conn: &Connection, path: &str, iface: &str) {
    if let Ok(proxy) = Proxy::new(conn, PORTAL_DEST, path, iface) {
        let _: Result<(), _> = proxy.call("Close", &());
    }
}

fn wait_for_portal_response(
    conn: &Connection,
    iter: &mut MessageIterator,
    request_path: &str,
    stop_flag: &AtomicBool,
    timeout: Duration,
) -> Result<(u32, HashMap<String, OwnedValue>), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if stop_flag.load(Ordering::Acquire) {
            close_portal_object_best_effort(conn, request_path, PORTAL_REQUEST_IFACE);
            return Err("Wayland GlobalShortcuts portal request cancelled".to_owned());
        }
        let Some(msg_res) = iter.next() else {
            break;
        };
        let Ok(msg) = msg_res else {
            continue;
        };
        let header = msg.header();
        if header.message_type() != MessageType::Signal {
            continue;
        }
        let path_matches = header.path().is_some_and(|p| p.as_str() == request_path);
        let iface_matches = header
            .interface()
            .is_some_and(|i| i.as_str() == PORTAL_REQUEST_IFACE);
        let member_matches = header.member().is_some_and(|m| m.as_str() == "Response");
        if path_matches
            && iface_matches
            && member_matches
            && let Ok((code, results)) = msg
                .body()
                .deserialize::<(u32, HashMap<String, OwnedValue>)>()
        {
            return Ok((code, results));
        }
    }
    close_portal_object_best_effort(conn, request_path, PORTAL_REQUEST_IFACE);
    Err("timed out waiting for XDG Desktop Portal GlobalShortcuts response".to_owned())
}

fn extract_bound_shortcut_ids(results: &HashMap<String, OwnedValue>) -> Vec<String> {
    let Some(val) = results.get("shortcuts") else {
        return Vec::new();
    };
    if let Ok(entries) = <Vec<(String, HashMap<String, OwnedValue>)>>::try_from(val.clone()) {
        return entries.into_iter().map(|(id, _)| id).collect();
    }
    Vec::new()
}

fn extract_session_handle(results: &HashMap<String, OwnedValue>) -> Option<String> {
    let val = results.get("session_handle")?;
    if let Ok(s) = String::try_from(val.clone())
        && !s.is_empty()
    {
        return Some(s);
    }
    if let Ok(p) = OwnedObjectPath::try_from(val.clone()) {
        let s = p.as_str().to_owned();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

pub(super) struct PortalHotkeySubscription {
    rx: Receiver<HotkeyEventKind>,
    stop_flag: Arc<AtomicBool>,
    toggle_held: Arc<AtomicBool>,
    active_request_path: Arc<Mutex<Option<String>>>,
    active_session_path: Arc<Mutex<Option<String>>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl HotkeySubscription for PortalHotkeySubscription {
    fn poll_event(&self) -> Option<HotkeyEventKind> {
        self.rx.try_recv().ok()
    }
}

impl Drop for PortalHotkeySubscription {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.toggle_held.store(false, Ordering::Release);

        let req_path = self
            .active_request_path
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        let sess_path = self
            .active_session_path
            .lock()
            .ok()
            .and_then(|mut g| g.take());
        if (req_path.is_some() || sess_path.is_some())
            && let Ok(conn) = Connection::session()
        {
            if let Some(req) = req_path {
                close_portal_object_best_effort(&conn, &req, PORTAL_REQUEST_IFACE);
            }
            if let Some(sess) = sess_path {
                close_portal_object_best_effort(&conn, &sess, PORTAL_SESSION_IFACE);
            }
        }

        if let Ok(mut slot) = self.worker.lock()
            && let Some(handle) = slot.take()
            && handle.thread().id() != thread::current().id()
        {
            let _ = handle.join();
        }
    }
}

pub(super) fn try_register_portal_hotkeys(
    toggle_spec: &str,
    compact_spec: &str,
    pause_spec: &str,
    required_slot: Option<HotkeyEventKind>,
    toggle_held: Arc<AtomicBool>,
    on_issue: HotkeyRegistrationIssueCallback,
) -> Result<Box<dyn HotkeySubscription>, PlatformError> {
    let toggle_trigger = to_xdg_portal_preferred_trigger(toggle_spec)
        .ok_or_else(|| PlatformError::Hotkey(format!("unsupported hotkey '{toggle_spec}'")))?;
    let compact_trigger = to_xdg_portal_preferred_trigger(compact_spec)
        .ok_or_else(|| PlatformError::Hotkey(format!("unsupported hotkey '{compact_spec}'")))?;
    let pause_trigger = to_xdg_portal_preferred_trigger(pause_spec)
        .ok_or_else(|| PlatformError::Hotkey(format!("unsupported hotkey '{pause_spec}'")))?;

    let conn = Connection::session()
        .map_err(|err| PlatformError::Unsupported(format!("D-Bus session unavailable: {err}")))?;
    let portal_proxy = Proxy::new(
        &conn,
        PORTAL_DEST,
        PORTAL_OBJECT_PATH,
        PORTAL_GLOBAL_SHORTCUTS_IFACE,
    )
    .map_err(|err| PlatformError::Unsupported(format!("Portal proxy failed: {err}")))?;

    let version: u32 = portal_proxy.get_property("version").map_err(|err| {
        PlatformError::Unsupported(format!(
            "XDG Desktop Portal GlobalShortcuts unavailable on this compositor: {err}"
        ))
    })?;
    if version == 0 {
        return Err(PlatformError::Unsupported(
            "XDG Desktop Portal GlobalShortcuts reported version 0".to_owned(),
        ));
    }

    let (tx, rx) = crossbeam_channel::bounded::<HotkeyEventKind>(32);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let active_request_path = Arc::new(Mutex::new(None));
    let active_session_path = Arc::new(Mutex::new(None));

    let worker_stop = Arc::clone(&stop_flag);
    let worker_held = Arc::clone(&toggle_held);
    let worker_req = Arc::clone(&active_request_path);
    let worker_sess = Arc::clone(&active_session_path);
    let specs_owned = (
        toggle_spec.to_owned(),
        toggle_trigger,
        compact_spec.to_owned(),
        compact_trigger,
        pause_spec.to_owned(),
        pause_trigger,
    );

    let params = PortalWorkerParams {
        conn,
        specs: specs_owned,
        required_slot,
        tx,
        stop_flag: worker_stop,
        toggle_held: worker_held,
        active_request_path: worker_req,
        active_session_path: worker_sess,
        on_issue,
    };

    let worker = thread::Builder::new()
        .name("cbx-wayland-portal-shortcuts".to_owned())
        .spawn(move || {
            run_portal_session_worker(params);
        })
        .map_err(|err| {
            PlatformError::Hotkey(format!("spawn Wayland portal hotkey worker failed: {err}"))
        })?;

    Ok(Box::new(PortalHotkeySubscription {
        rx,
        stop_flag,
        toggle_held,
        active_request_path,
        active_session_path,
        worker: Mutex::new(Some(worker)),
    }))
}

struct PortalWorkerParams {
    conn: Connection,
    specs: (String, String, String, String, String, String),
    required_slot: Option<HotkeyEventKind>,
    tx: Sender<HotkeyEventKind>,
    stop_flag: Arc<AtomicBool>,
    toggle_held: Arc<AtomicBool>,
    active_request_path: Arc<Mutex<Option<String>>>,
    active_session_path: Arc<Mutex<Option<String>>>,
    on_issue: HotkeyRegistrationIssueCallback,
}

fn run_portal_session_worker(params: PortalWorkerParams) {
    let PortalWorkerParams {
        conn,
        specs,
        required_slot,
        tx,
        stop_flag,
        toggle_held,
        active_request_path,
        active_session_path,
        on_issue,
    } = params;
    let (toggle_spec, toggle_trig, compact_spec, compact_trig, pause_spec, pause_trig) = specs;
    let Ok(portal_proxy) = Proxy::new(
        &conn,
        PORTAL_DEST,
        PORTAL_OBJECT_PATH,
        PORTAL_GLOBAL_SHORTCUTS_IFACE,
    ) else {
        return;
    };

    let create_token = next_portal_token("req_create");
    let session_token = next_portal_token("sess");
    let Some(expected_create_req) = expected_request_path(&conn, &create_token) else {
        return;
    };
    let Ok(mut sig_iter) = MessageIterator::for_match_rule(
        zbus::MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PORTAL_REQUEST_IFACE)
            .map(|b| b.build())
            .unwrap_or_else(|_| {
                zbus::MatchRule::builder()
                    .msg_type(MessageType::Signal)
                    .build()
            }),
        &conn,
        Some(64),
    ) else {
        return;
    };

    if let Ok(mut g) = active_request_path.lock() {
        *g = Some(expected_create_req.clone());
    }

    let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
    create_opts.insert("handle_token", Value::from(create_token.as_str()));
    create_opts.insert("session_handle_token", Value::from(session_token.as_str()));

    let actual_create_path =
        match portal_proxy.call::<_, _, OwnedObjectPath>("CreateSession", &(create_opts,)) {
            Ok(p) => p.as_str().to_owned(),
            Err(err) => {
                on_issue(HotkeyRegistrationIssue {
                    slot: required_slot,
                    shortcut: toggle_spec,
                    reason: format!("Portal CreateSession failed: {err}"),
                });
                return;
            }
        };
    if let Ok(mut g) = active_request_path.lock() {
        *g = Some(actual_create_path.clone());
    }

    let session_path = match wait_for_portal_response(
        &conn,
        &mut sig_iter,
        &actual_create_path,
        &stop_flag,
        CREATE_SESSION_TIMEOUT,
    ) {
        Ok((0, results)) => match extract_session_handle(&results) {
            Some(s) => s,
            None => {
                on_issue(HotkeyRegistrationIssue {
                    slot: required_slot,
                    shortcut: toggle_spec,
                    reason: "Portal CreateSession returned empty session_handle".to_owned(),
                });
                return;
            }
        },
        Ok((code, _)) => {
            on_issue(HotkeyRegistrationIssue {
                slot: required_slot,
                shortcut: toggle_spec,
                reason: format!("Portal CreateSession rejected (code {code})"),
            });
            return;
        }
        Err(err) => {
            if !stop_flag.load(Ordering::Acquire) {
                on_issue(HotkeyRegistrationIssue {
                    slot: required_slot,
                    shortcut: toggle_spec,
                    reason: err,
                });
            }
            return;
        }
    };

    if let Ok(mut g) = active_request_path.lock() {
        *g = None;
    }
    if stop_flag.load(Ordering::Acquire) {
        close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
        return;
    }
    if let Ok(mut g) = active_session_path.lock() {
        *g = Some(session_path.clone());
    }

    let bind_token = next_portal_token("req_bind");
    if let Some(exp_bind) = expected_request_path(&conn, &bind_token)
        && let Ok(mut g) = active_request_path.lock()
    {
        *g = Some(exp_bind);
    }

    fn build_entry<'a>(desc: &'static str, trig: &'a str) -> HashMap<&'static str, Value<'a>> {
        let mut m = HashMap::new();
        m.insert("description", Value::from(desc));
        m.insert("preferred_trigger", Value::from(trig));
        m
    }
    let shortcuts_arg = vec![
        (
            PORTAL_SHORTCUT_ID_TOGGLE,
            build_entry("Toggle ClipboardX Panel", &toggle_trig),
        ),
        (
            PORTAL_SHORTCUT_ID_COMPACT,
            build_entry("Toggle Compact Mode", &compact_trig),
        ),
        (
            PORTAL_SHORTCUT_ID_PAUSE,
            build_entry("Pause or Resume Capture", &pause_trig),
        ),
    ];
    let mut bind_opts: HashMap<&str, Value<'_>> = HashMap::new();
    bind_opts.insert("handle_token", Value::from(bind_token.as_str()));

    let Ok(session_obj_path) = zbus::zvariant::ObjectPath::try_from(session_path.as_str()) else {
        close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
        return;
    };

    let actual_bind_path = match portal_proxy.call::<_, _, OwnedObjectPath>(
        "BindShortcuts",
        &(session_obj_path, shortcuts_arg, "", bind_opts),
    ) {
        Ok(p) => p.as_str().to_owned(),
        Err(err) => {
            on_issue(HotkeyRegistrationIssue {
                slot: required_slot,
                shortcut: toggle_spec,
                reason: format!("Portal BindShortcuts failed: {err}"),
            });
            close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
            return;
        }
    };
    if let Ok(mut g) = active_request_path.lock() {
        *g = Some(actual_bind_path.clone());
    }

    let bind_outcome = wait_for_portal_response(
        &conn,
        &mut sig_iter,
        &actual_bind_path,
        &stop_flag,
        BIND_SHORTCUTS_TIMEOUT,
    );
    if let Ok(mut g) = active_request_path.lock() {
        *g = None;
    }

    let requested_table = [
        (
            PORTAL_SHORTCUT_ID_TOGGLE,
            HotkeyEventKind::TogglePanelPressed,
            toggle_spec.as_str(),
        ),
        (
            PORTAL_SHORTCUT_ID_COMPACT,
            HotkeyEventKind::ToggleCompactPressed,
            compact_spec.as_str(),
        ),
        (
            PORTAL_SHORTCUT_ID_PAUSE,
            HotkeyEventKind::TogglePausePressed,
            pause_spec.as_str(),
        ),
    ];

    match bind_outcome {
        Ok((code, results)) => {
            let bound_owned = extract_bound_shortcut_ids(&results);
            let bound_refs: Vec<&str> = bound_owned.iter().map(String::as_str).collect();
            match evaluate_portal_bound_shortcuts(&requested_table, &bound_refs, code) {
                Ok(partial_issues) => {
                    for issue in partial_issues {
                        on_issue(issue);
                    }
                }
                Err((slot, shortcut, reason)) => {
                    on_issue(HotkeyRegistrationIssue {
                        slot: slot.or(required_slot),
                        shortcut,
                        reason,
                    });
                    close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
                    return;
                }
            }
        }
        Err(reason) => {
            if !stop_flag.load(Ordering::Acquire) {
                on_issue(HotkeyRegistrationIssue {
                    slot: required_slot,
                    shortcut: toggle_spec,
                    reason,
                });
            }
            close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
            return;
        }
    }

    drop(sig_iter);
    let Ok(mut shortcut_signals) = MessageIterator::for_match_rule(
        zbus::MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PORTAL_GLOBAL_SHORTCUTS_IFACE)
            .map(|b| b.build())
            .unwrap_or_else(|_| {
                zbus::MatchRule::builder()
                    .msg_type(MessageType::Signal)
                    .build()
            }),
        &conn,
        Some(64),
    ) else {
        close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
        return;
    };

    while !stop_flag.load(Ordering::Acquire) {
        let Some(msg_res) = shortcut_signals.next() else {
            break;
        };
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        let Ok(msg) = msg_res else {
            continue;
        };
        let header = msg.header();
        let Some(member) = header.member().map(|m| m.as_str()) else {
            continue;
        };
        let is_activated = match member {
            "Activated" => true,
            "Deactivated" => false,
            _ => continue,
        };
        if let Ok((sess_obj, shortcut_id, _ts, _opts)) =
            msg.body()
                .deserialize::<(OwnedObjectPath, String, u64, HashMap<String, OwnedValue>)>()
            && sess_obj.as_str() == session_path
        {
            if shortcut_id == PORTAL_SHORTCUT_ID_TOGGLE {
                toggle_held.store(is_activated, Ordering::Release);
            }
            if let Some(ev) = map_portal_shortcut_signal(&shortcut_id, is_activated) {
                let _ = tx.try_send(ev);
            }
        }
    }

    toggle_held.store(false, Ordering::Release);
    close_portal_object_best_effort(&conn, &session_path, PORTAL_SESSION_IFACE);
}
