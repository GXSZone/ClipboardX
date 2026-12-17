//! Embedded GNOME Shell 45-50 ESM companion bridge extension and safe local deployment helpers.
//!
//! GNOME Mutter intentionally omits `ext-data-control-v1` / `zwlr-data-control-v1` and foreground
//! window introspection for regular Wayland clients. Deploying this minimal, local-session-only
//! GNOME Shell extension (`clipboardx-bridge@gxszone.github.io`) exposes Mutter's native
//! `Meta.Selection` clipboard events/transfers and `global.display.focus_window` metadata over
//! the user's private D-Bus session bus (`org.clipboardx.GnomeBridge`) without a top-bar
//! remote-desktop warning banner and without background polling.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use cbx_model::DesktopCompanionBridgeStatus;

/// Canonical GNOME Shell extension UUID installed under `$XDG_DATA_HOME/gnome-shell/extensions/`.
pub const GNOME_BRIDGE_EXTENSION_UUID: &str = "clipboardx-bridge@gxszone.github.io";

/// Session D-Bus well-known bus name owned by the active GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_NAME: &str = "org.clipboardx.GnomeBridge";

/// Session D-Bus object path exported by the GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_PATH: &str = "/org/clipboardx/GnomeBridge";

/// Session D-Bus interface name exported by the GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_IFACE: &str = "org.clipboardx.GnomeBridge";

/// Monotonic revision of the embedded GNOME Shell extension bundle.
pub const GNOME_BRIDGE_EXTENSION_VERSION: u32 = 1;

/// Wire protocol version returned by `org.clipboardx.GnomeBridge.GetVersion()`.
pub const GNOME_BRIDGE_PROTOCOL_VERSION: u32 = 1;

/// Embedded `metadata.json` targeting GNOME Shell 45 through 50 (ESM extension contract).
pub const GNOME_BRIDGE_METADATA_JSON: &str = r#"{
  "uuid": "clipboardx-bridge@gxszone.github.io",
  "name": "ClipboardX Wayland Bridge",
  "description": "Local user-session D-Bus bridge exposing Mutter clipboard selection and foreground window metadata to ClipboardX on GNOME Wayland.",
  "version": 1,
  "shell-version": ["45", "46", "47", "48", "49", "50"],
  "url": "https://github.com/GXSZone/ClipboardX"
}
"#;

/// Embedded `extension.js` adhering to GNOME Shell 45-50 ESM and extensions.gnome.org lifecycle rules.
///
/// Privacy and stability guarantees:
/// - `ClipboardChanged(generation, mime_types)` broadcasts metadata only; never clipboard plaintext.
/// - `ReadMime` runs asynchronously via `selection.transfer_async` with a bounded 1500ms timeout
///   and 32 MiB hard ceiling so stalled source clients can never freeze GNOME Shell.
/// - `disable()` disconnects all signals, cancels in-flight transfers, removes timers, unexports
///   the D-Bus object, and releases the session bus name.
pub const GNOME_BRIDGE_EXTENSION_JS: &str = r#"import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'org.clipboardx.GnomeBridge';
const OBJECT_PATH = '/org/clipboardx/GnomeBridge';
const PROTOCOL_VERSION = 1;
const MAX_TRANSFER_BYTES = 32 * 1024 * 1024;
const MAX_MIME_LENGTH = 256;
const TRANSFER_TIMEOUT_MS = 1500;

const DBUS_INTERFACE_XML = `
<node>
  <interface name="org.clipboardx.GnomeBridge">
    <method name="GetVersion">
      <arg type="u" direction="out" name="version"/>
    </method>
    <method name="ListMimeTypes">
      <arg type="as" direction="out" name="mime_types"/>
    </method>
    <method name="ReadMime">
      <arg type="s" direction="in" name="mime_type"/>
      <arg type="u" direction="in" name="max_bytes"/>
      <arg type="ay" direction="out" name="data"/>
    </method>
    <method name="WriteMime">
      <arg type="s" direction="in" name="mime_type"/>
      <arg type="ay" direction="in" name="data"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="Clear">
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="GetActiveWindow">
      <arg type="s" direction="out" name="app_name"/>
      <arg type="s" direction="out" name="wm_class"/>
      <arg type="s" direction="out" name="title"/>
      <arg type="b" direction="out" name="is_fullscreen"/>
      <arg type="u" direction="out" name="pid"/>
    </method>
    <method name="ListRunningApps">
      <arg type="as" direction="out" name="apps"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="t" name="generation"/>
      <arg type="as" name="mime_types"/>
    </signal>
  </interface>
</node>`;

function isValidMime(mime) {
    if (typeof mime !== 'string' || mime.length === 0 || mime.length > MAX_MIME_LENGTH) {
        return false;
    }
    for (let i = 0; i < mime.length; i++) {
        const code = mime.charCodeAt(i);
        if (code < 0x20 || code === 0x7f) {
            return false;
        }
    }
    return true;
}

function toUint8Array(value) {
    if (value instanceof Uint8Array) {
        return value;
    }
    if (Array.isArray(value)) {
        return Uint8Array.from(value);
    }
    return new Uint8Array(0);
}

export default class ClipboardXWaylandBridgeExtension extends Extension {
    enable() {
        this._generation = 0;
        this._pendingCancellables = new Set();
        this._pendingTimeouts = new Set();
        this._dbusObject = null;
        this._busOwnerId = 0;
        this._ownerChangedId = 0;

        this._selection = global.display.get_selection();
        this._ownerChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType, _selectionSource) => {
                if (selectionType !== Meta.SelectionType.SELECTION_CLIPBOARD) {
                    return;
                }
                this._generation += 1;
                const mimes = this._currentMimeTypes();
                if (this._dbusObject) {
                    this._dbusObject.emit_signal(
                        'ClipboardChanged',
                        new GLib.Variant('(tas)', [this._generation, mimes]),
                    );
                }
            },
        );

        this._dbusObject = Gio.DBusExportedObject.wrapJSObject(DBUS_INTERFACE_XML, this);
        this._dbusObject.export(Gio.DBus.session, OBJECT_PATH);
        this._busOwnerId = Gio.DBus.session.own_name(
            BUS_NAME,
            Gio.BusNameOwnerFlags.REPLACE,
            null,
            null,
        );
    }

    disable() {
        if (this._selection && this._ownerChangedId) {
            this._selection.disconnect(this._ownerChangedId);
        }
        this._ownerChangedId = 0;
        this._selection = null;

        for (const timeoutId of this._pendingTimeouts) {
            GLib.Source.remove(timeoutId);
        }
        this._pendingTimeouts.clear();

        for (const cancellable of this._pendingCancellables) {
            cancellable.cancel();
        }
        this._pendingCancellables.clear();

        if (this._dbusObject) {
            this._dbusObject.unexport();
            this._dbusObject = null;
        }
        if (this._busOwnerId) {
            Gio.DBus.session.unown_name(this._busOwnerId);
            this._busOwnerId = 0;
        }
    }

    _currentMimeTypes() {
        if (!this._selection) {
            return [];
        }
        try {
            const raw = this._selection.get_mimetypes(Meta.SelectionType.SELECTION_CLIPBOARD);
            if (!Array.isArray(raw)) {
                return [];
            }
            return raw.filter(isValidMime).slice(0, 256);
        } catch (_err) {
            return [];
        }
    }

    GetVersion() {
        return PROTOCOL_VERSION;
    }

    ListMimeTypes() {
        return this._currentMimeTypes();
    }

    ReadMimeAsync(params, invocation) {
        const [mimeType, requestedMax] = params;
        if (!this._selection || !isValidMime(mimeType)) {
            invocation.return_dbus_error(
                `${BUS_NAME}.Error.InvalidMime`,
                'Invalid or unavailable MIME type',
            );
            return;
        }

        const boundedMax = Math.max(
            1,
            Math.min(Number(requestedMax) || MAX_TRANSFER_BYTES, MAX_TRANSFER_BYTES),
        );
        const outStream = Gio.MemoryOutputStream.new_resizable();
        const cancellable = new Gio.Cancellable();
        this._pendingCancellables.add(cancellable);

        let timeoutId = 0;
        timeoutId = GLib.timeout_add(GLib.PRIORITY_DEFAULT, TRANSFER_TIMEOUT_MS, () => {
            this._pendingTimeouts.delete(timeoutId);
            timeoutId = 0;
            cancellable.cancel();
            return GLib.SOURCE_REMOVE;
        });
        this._pendingTimeouts.add(timeoutId);

        const cleanup = () => {
            this._pendingCancellables.delete(cancellable);
            if (timeoutId) {
                GLib.Source.remove(timeoutId);
                this._pendingTimeouts.delete(timeoutId);
                timeoutId = 0;
            }
        };

        try {
            this._selection.transfer_async(
                Meta.SelectionType.SELECTION_CLIPBOARD,
                mimeType,
                -1,
                outStream,
                cancellable,
                (selection, res) => {
                    cleanup();
                    try {
                        selection.transfer_finish(res);
                        outStream.close(null);
                        const glibBytes = outStream.steal_as_bytes();
                        const raw = glibBytes ? glibBytes.get_data() : new Uint8Array(0);
                        const bytes = toUint8Array(raw);
                        if (bytes.length > boundedMax) {
                            if (mimeType.startsWith('text/') || mimeType === 'UTF8_STRING') {
                                invocation.return_value(
                                    new GLib.Variant('(ay)', [bytes.subarray(0, boundedMax)]),
                                );
                            } else {
                                invocation.return_dbus_error(
                                    `${BUS_NAME}.Error.TooLarge`,
                                    'Clipboard payload exceeds maximum size limit',
                                );
                            }
                            return;
                        }
                        invocation.return_value(new GLib.Variant('(ay)', [bytes]));
                    } catch (_err) {
                        invocation.return_dbus_error(
                            `${BUS_NAME}.Error.TransferFailed`,
                            'Clipboard selection transfer failed or timed out',
                        );
                    }
                },
            );
        } catch (_err) {
            cleanup();
            invocation.return_dbus_error(
                `${BUS_NAME}.Error.TransferFailed`,
                'Failed to initiate clipboard selection transfer',
            );
        }
    }

    WriteMime(mimeType, data) {
        if (!this._selection || !isValidMime(mimeType)) {
            return false;
        }
        const bytes = toUint8Array(data);
        if (bytes.length > MAX_TRANSFER_BYTES) {
            return false;
        }
        try {
            const payload = GLib.Bytes.new(bytes);
            const source = Meta.SelectionSourceMemory.new(mimeType, payload);
            this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
            return true;
        } catch (_err) {
            return false;
        }
    }

    Clear() {
        if (!this._selection) {
            return false;
        }
        try {
            const empty = GLib.Bytes.new(new Uint8Array(0));
            const source = Meta.SelectionSourceMemory.new('text/plain;charset=utf-8', empty);
            this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
            return true;
        } catch (_err) {
            return false;
        }
    }

    GetActiveWindow() {
        try {
            const win = global.display.focus_window;
            if (!win) {
                return ['', '', '', false, 0];
            }
            let appName = '';
            try {
                const tracker = Shell.WindowTracker.get_default();
                const app = tracker ? tracker.get_window_app(win) : null;
                if (app) {
                    appName = app.get_name() || '';
                }
            } catch (_err) {
                appName = '';
            }
            const wmClass = win.get_wm_class() || win.get_wm_class_instance() || '';
            const title = win.get_title() || '';
            const isFullscreen = Boolean(win.is_fullscreen());
            const rawPid = typeof win.get_pid === 'function' ? Number(win.get_pid()) : 0;
            const pid = Number.isFinite(rawPid) && rawPid > 0 ? Math.trunc(rawPid) >>> 0 : 0;
            return [appName, wmClass, title, isFullscreen, pid];
        } catch (_err) {
            return ['', '', '', false, 0];
        }
    }

    ListRunningApps() {
        const seen = new Set();
        const result = [];
        const push = name => {
            if (typeof name !== 'string') {
                return;
            }
            const trimmed = name.trim();
            if (!trimmed || seen.has(trimmed.toLowerCase())) {
                return;
            }
            seen.add(trimmed.toLowerCase());
            result.push(trimmed);
        };

        try {
            const appSystem = Shell.AppSystem.get_default();
            const running = appSystem ? appSystem.get_running() : [];
            for (const app of running) {
                push(app.get_name());
            }
        } catch (_err) {
            // Fall through to actor window scan.
        }

        try {
            for (const actor of global.get_window_actors()) {
                const win = actor && typeof actor.get_meta_window === 'function'
                    ? actor.get_meta_window()
                    : null;
                if (!win || win.is_skip_taskbar()) {
                    continue;
                }
                push(win.get_wm_class() || win.get_wm_class_instance());
            }
        } catch (_err) {
            // Ignore transient shell enumeration errors.
        }

        return result.slice(0, 128);
    }
}
"#;

/// Local installation state of the GNOME Shell companion extension files on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GnomeExtensionDiskState {
    NotInstalled,
    InstalledOutdated,
    InstalledCurrent,
}

/// Detects whether desktop environment variables identify a GNOME Shell session (e.g.
/// `ubuntu:GNOME`, `GNOME`, `pop:GNOME`, `GNOME-Classic:GNOME`), avoiding false positives on
/// KDE, Hyprland, Sway, River, or COSMIC.
pub fn is_gnome_desktop_env(
    xdg_current_desktop: Option<&str>,
    desktop_session: Option<&str>,
) -> bool {
    let matches_gnome_token = |raw: Option<&str>| {
        raw.is_some_and(|value| {
            value
                .split([':', ';', ','])
                .map(str::trim)
                .filter(|seg| !seg.is_empty())
                .any(|seg| {
                    let lower = seg.to_ascii_lowercase();
                    lower == "gnome"
                        || lower.starts_with("gnome-")
                        || lower.ends_with("-gnome")
                        || lower == "ubuntu"
                        || lower == "ubuntu-wayland"
                })
        })
    };
    matches_gnome_token(xdg_current_desktop) || matches_gnome_token(desktop_session)
}

/// Resolves the user-local GNOME Shell extensions directory (`$XDG_DATA_HOME/gnome-shell/extensions`
/// or `$HOME/.local/share/gnome-shell/extensions`).
pub fn resolve_gnome_extensions_root(
    xdg_data_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(data_home) = xdg_data_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(data_home)
                .join("gnome-shell")
                .join("extensions"),
        );
    }
    let home_dir = home.map(str::trim).filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home_dir)
            .join(".local")
            .join("share")
            .join("gnome-shell")
            .join("extensions"),
    )
}

/// Returns the canonical installation directory for the ClipboardX GNOME Shell companion extension.
pub fn gnome_bridge_extension_dir(extensions_root: &Path) -> PathBuf {
    extensions_root.join(GNOME_BRIDGE_EXTENSION_UUID)
}

/// Inspects on-disk extension files in `ext_dir` to determine whether the embedded companion
/// extension is missing, outdated, or already up to date.
pub fn inspect_gnome_extension_files(ext_dir: &Path) -> GnomeExtensionDiskState {
    let meta_path = ext_dir.join("metadata.json");
    let js_path = ext_dir.join("extension.js");
    let (Ok(meta_raw), Ok(js_raw)) = (fs::read_to_string(&meta_path), fs::read_to_string(&js_path))
    else {
        return GnomeExtensionDiskState::NotInstalled;
    };
    if meta_raw.trim().is_empty() || js_raw.trim().is_empty() {
        return GnomeExtensionDiskState::InstalledOutdated;
    }
    if meta_raw == GNOME_BRIDGE_METADATA_JSON && js_raw == GNOME_BRIDGE_EXTENSION_JS {
        GnomeExtensionDiskState::InstalledCurrent
    } else {
        GnomeExtensionDiskState::InstalledOutdated
    }
}

/// Maps desktop session classification, native data-control support, live bridge availability,
/// and on-disk extension state into the canonical [`DesktopCompanionBridgeStatus`].
pub const fn classify_gnome_companion_bridge_status(
    is_wayland: bool,
    is_gnome_desktop: bool,
    has_native_data_control: bool,
    bridge_dbus_active: bool,
    disk_state: GnomeExtensionDiskState,
) -> DesktopCompanionBridgeStatus {
    if !is_wayland {
        return DesktopCompanionBridgeStatus::NotApplicable;
    }
    if bridge_dbus_active {
        return DesktopCompanionBridgeStatus::Active;
    }
    if !is_gnome_desktop || has_native_data_control {
        return DesktopCompanionBridgeStatus::NotApplicable;
    }
    match disk_state {
        GnomeExtensionDiskState::NotInstalled => DesktopCompanionBridgeStatus::NotInstalled,
        GnomeExtensionDiskState::InstalledOutdated => {
            DesktopCompanionBridgeStatus::InstalledOutdated
        }
        GnomeExtensionDiskState::InstalledCurrent => {
            DesktopCompanionBridgeStatus::InstalledInactive
        }
    }
}

fn atomic_write_file(target: &Path, content: &str) -> io::Result<()> {
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("extension");
    let tmp_path = target.with_file_name(format!(".{file_name}.tmp.{}", std::process::id()));
    fs::write(&tmp_path, content.as_bytes())?;
    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Atomically deploys `metadata.json` and `extension.js` into `<extensions_root>/<uuid>/`.
pub fn install_gnome_bridge_extension_to(extensions_root: &Path) -> io::Result<PathBuf> {
    let ext_dir = gnome_bridge_extension_dir(extensions_root);
    fs::create_dir_all(&ext_dir)?;
    atomic_write_file(&ext_dir.join("metadata.json"), GNOME_BRIDGE_METADATA_JSON)?;
    atomic_write_file(&ext_dir.join("extension.js"), GNOME_BRIDGE_EXTENSION_JS)?;
    Ok(ext_dir)
}

/// Parses `gnome-extensions enable` exit status and stderr output to determine whether the
/// extension was enabled live or requires a GNOME Wayland session logout/login to discover
/// newly added extension directories.
pub fn classify_gnome_extensions_enable_result(exit_ok: bool, stderr: &str) -> (bool, bool) {
    if exit_ok {
        return (true, false);
    }
    let lower = stderr.to_ascii_lowercase();
    let needs_relogin = lower.contains("does not exist")
        || lower.contains("not found")
        || lower.contains("cannot find")
        || lower.contains("unknown extension");
    (false, needs_relogin)
}

#[cfg(target_os = "linux")]
pub(crate) use linux_imp::{
    detect_gnome_companion_bridge_status_live, install_and_enable_gnome_bridge_extension,
};

#[cfg(target_os = "linux")]
mod linux_imp {
    use std::process::{Command, Stdio};
    use std::thread;
    use std::time::{Duration, Instant};

    use cbx_model::{CompanionBridgeInstallReport, DesktopCompanionBridgeStatus, PlatformError};

    use super::{
        GNOME_BRIDGE_EXTENSION_UUID, GnomeExtensionDiskState,
        classify_gnome_companion_bridge_status, classify_gnome_extensions_enable_result,
        gnome_bridge_extension_dir, inspect_gnome_extension_files,
        install_gnome_bridge_extension_to, is_gnome_desktop_env, resolve_gnome_extensions_root,
    };

    const GNOME_EXTENSIONS_CLI_TIMEOUT: Duration = Duration::from_secs(2);

    fn resolve_extensions_root_from_env() -> Option<std::path::PathBuf> {
        let xdg_data_home = std::env::var("XDG_DATA_HOME").ok();
        let home = std::env::var("HOME").ok();
        resolve_gnome_extensions_root(xdg_data_home.as_deref(), home.as_deref())
    }

    fn inspect_disk_state_from_env() -> GnomeExtensionDiskState {
        let Some(root) = resolve_extensions_root_from_env() else {
            return GnomeExtensionDiskState::NotInstalled;
        };
        inspect_gnome_extension_files(&gnome_bridge_extension_dir(&root))
    }

    pub(crate) fn detect_gnome_companion_bridge_status_live(
        is_wayland: bool,
        has_native_data_control: bool,
        bridge_dbus_active: bool,
    ) -> DesktopCompanionBridgeStatus {
        let xdg_desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        let desktop_session = std::env::var("DESKTOP_SESSION").ok();
        let is_gnome = is_gnome_desktop_env(xdg_desktop.as_deref(), desktop_session.as_deref());
        let disk_state = if is_wayland && is_gnome {
            inspect_disk_state_from_env()
        } else {
            GnomeExtensionDiskState::NotInstalled
        };
        classify_gnome_companion_bridge_status(
            is_wayland,
            is_gnome,
            has_native_data_control,
            bridge_dbus_active,
            disk_state,
        )
    }

    fn try_enable_via_gnome_extensions_cli() -> (bool, bool) {
        let Ok(mut child) = Command::new("gnome-extensions")
            .args(["enable", GNOME_BRIDGE_EXTENSION_UUID])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return (false, true);
        };

        let deadline = Instant::now() + GNOME_EXTENSIONS_CLI_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break Some(st),
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        break None;
                    }
                    thread::sleep(Duration::from_millis(20));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
            }
        };

        let Some(exit_status) = status else {
            return (false, true);
        };
        let stderr_text = child
            .stderr
            .take()
            .and_then(|mut s| {
                let mut buf = String::new();
                std::io::Read::read_to_string(&mut s, &mut buf).ok()?;
                Some(buf)
            })
            .unwrap_or_default();
        classify_gnome_extensions_enable_result(exit_status.success(), &stderr_text)
    }

    pub(crate) fn install_and_enable_gnome_bridge_extension(
        is_bridge_active: impl Fn() -> bool,
    ) -> Result<CompanionBridgeInstallReport, PlatformError> {
        let root = resolve_extensions_root_from_env().ok_or_else(|| {
            PlatformError::Unsupported(
                "cannot resolve GNOME Shell extensions directory (HOME and XDG_DATA_HOME unset)"
                    .to_owned(),
            )
        })?;
        let ext_dir = install_gnome_bridge_extension_to(&root).map_err(|err| {
            PlatformError::Unsupported(format!(
                "failed to write GNOME Shell companion extension files: {err}"
            ))
        })?;

        let (enabled_automatically, mut restart_session_recommended) =
            try_enable_via_gnome_extensions_cli();

        // Give GNOME Shell a brief grace window to export `org.clipboardx.GnomeBridge` after
        // `gnome-extensions enable` succeeds on an already-known extension directory.
        let mut active = is_bridge_active();
        if enabled_automatically && !active {
            for _ in 0..8 {
                thread::sleep(Duration::from_millis(60));
                if is_bridge_active() {
                    active = true;
                    break;
                }
            }
        }
        if !active && !enabled_automatically {
            restart_session_recommended = true;
        }
        let status_after = if active {
            DesktopCompanionBridgeStatus::Active
        } else {
            DesktopCompanionBridgeStatus::InstalledInactive
        };

        Ok(CompanionBridgeInstallReport {
            install_dir: ext_dir.to_string_lossy().into_owned(),
            enabled_automatically,
            restart_session_recommended,
            status_after,
        })
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "cbx_gnome_ext_{label}_{}_{nanos}",
            std::process::id()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn embedded_extension_metadata_and_script_match_gnome_45_to_50_contract() {
        assert!(GNOME_BRIDGE_METADATA_JSON.contains(GNOME_BRIDGE_EXTENSION_UUID));
        for ver in ["\"45\"", "\"46\"", "\"47\"", "\"48\"", "\"49\"", "\"50\""] {
            assert!(
                GNOME_BRIDGE_METADATA_JSON.contains(ver),
                "metadata.json missing shell-version {ver}"
            );
        }
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains(GNOME_BRIDGE_DBUS_NAME));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains(GNOME_BRIDGE_DBUS_PATH));
        assert!(
            GNOME_BRIDGE_EXTENSION_JS
                .contains("resource:///org/gnome/shell/extensions/extension.js")
        );
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("ReadMimeAsync"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("transfer_async"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("Meta.SelectionSourceMemory.new"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("unown_name"));
    }

    #[test]
    fn counterexample_desktop_env_detection_distinguishes_gnome_from_other_compositors() {
        assert!(is_gnome_desktop_env(Some("ubuntu:GNOME"), None));
        assert!(is_gnome_desktop_env(Some("GNOME"), None));
        assert!(is_gnome_desktop_env(Some("pop:GNOME"), None));
        assert!(is_gnome_desktop_env(Some("GNOME-Classic:GNOME"), None));
        assert!(is_gnome_desktop_env(None, Some("ubuntu-wayland")));

        assert!(!is_gnome_desktop_env(Some("KDE"), Some("plasma")));
        assert!(!is_gnome_desktop_env(Some("Hyprland"), Some("hyprland")));
        assert!(!is_gnome_desktop_env(Some("sway"), Some("sway")));
        assert!(!is_gnome_desktop_env(Some("COSMIC"), Some("cosmic")));
        assert!(!is_gnome_desktop_env(None, None));
    }

    #[test]
    fn counterexample_install_detects_missing_outdated_and_current_idempotently() {
        let root = unique_temp_dir("lifecycle");
        let ext_dir = gnome_bridge_extension_dir(&root);

        assert_eq!(
            inspect_gnome_extension_files(&ext_dir),
            GnomeExtensionDiskState::NotInstalled
        );

        let installed = install_gnome_bridge_extension_to(&root).unwrap();
        assert_eq!(installed, ext_dir);
        assert_eq!(
            inspect_gnome_extension_files(&ext_dir),
            GnomeExtensionDiskState::InstalledCurrent
        );

        // Simulate older extension bundle already installed on disk.
        fs::write(ext_dir.join("extension.js"), "// older revision").unwrap();
        assert_eq!(
            inspect_gnome_extension_files(&ext_dir),
            GnomeExtensionDiskState::InstalledOutdated
        );

        // Re-installing upgrades atomically back to current.
        let upgraded = install_gnome_bridge_extension_to(&root).unwrap();
        assert_eq!(upgraded, ext_dir);
        assert_eq!(
            inspect_gnome_extension_files(&ext_dir),
            GnomeExtensionDiskState::InstalledCurrent
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_gnome_extensions_enable_detects_relogin_requirement_for_new_extension() {
        assert_eq!(
            classify_gnome_extensions_enable_result(true, ""),
            (true, false)
        );
        assert_eq!(
            classify_gnome_extensions_enable_result(
                false,
                "Extension \"clipboardx-bridge@gxszone.github.io\" does not exist\n"
            ),
            (false, true)
        );
        assert_eq!(
            classify_gnome_extensions_enable_result(false, "permission denied"),
            (false, false)
        );
    }

    #[test]
    fn counterexample_root_resolution_prefers_xdg_data_home_over_home() {
        assert_eq!(
            resolve_gnome_extensions_root(Some("/custom/data"), Some("/home/alice")),
            Some(PathBuf::from("/custom/data/gnome-shell/extensions"))
        );
        assert_eq!(
            resolve_gnome_extensions_root(Some("   "), Some("/home/alice")),
            Some(PathBuf::from(
                "/home/alice/.local/share/gnome-shell/extensions"
            ))
        );
        assert_eq!(resolve_gnome_extensions_root(None, None), None);
    }

    proptest! {
        #[test]
        fn property_companion_bridge_status_matrix_never_leaks_to_non_wayland_or_data_control(
            is_wayland in any::<bool>(),
            is_gnome in any::<bool>(),
            has_data_control in any::<bool>(),
            bridge_active in any::<bool>(),
            disk_idx in 0u8..3u8,
        ) {
            let disk = match disk_idx {
                0 => GnomeExtensionDiskState::NotInstalled,
                1 => GnomeExtensionDiskState::InstalledOutdated,
                _ => GnomeExtensionDiskState::InstalledCurrent,
            };
            let status = classify_gnome_companion_bridge_status(
                is_wayland,
                is_gnome,
                has_data_control,
                bridge_active,
                disk,
            );

            if !is_wayland {
                prop_assert_eq!(status, DesktopCompanionBridgeStatus::NotApplicable);
            } else if bridge_active {
                prop_assert_eq!(status, DesktopCompanionBridgeStatus::Active);
            } else if !is_gnome || has_data_control {
                prop_assert_eq!(status, DesktopCompanionBridgeStatus::NotApplicable);
            } else {
                prop_assert!(status.is_applicable());
                prop_assert!(!status.is_active());
            }
        }
    }
}
