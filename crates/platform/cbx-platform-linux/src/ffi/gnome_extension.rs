//! Embedded GNOME Shell 45-50 ESM companion bridge extension (v2) and safe local deployment.
//!
//! GNOME Mutter intentionally omits `ext-data-control-v1` / `zwlr-data-control-v1` and foreground
//! window introspection for regular Wayland clients. Deploying this minimal, local-session-only
//! GNOME Shell extension (`clipboardx-bridge@gxszone.github.io`) exposes Mutter's native
//! `Meta.Selection` clipboard events/transfers and `global.display.focus_window` metadata over
//! the user's private D-Bus session bus (`org.clipboardx.GnomeBridge`) gated by a per-user `0o600`
//! 256-bit random session token (`gnome-bridge.token`).

#[cfg(target_os = "linux")]
use std::fs::File;
use std::fs::{self, OpenOptions};
#[cfg(target_os = "linux")]
use std::io::Read;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use cbx_model::DesktopCompanionBridgeStatus;

#[cfg(target_os = "linux")]
use super::portal_remote_desktop::is_private_portal_token_mode;

/// Canonical GNOME Shell extension UUID installed under `$XDG_DATA_HOME/gnome-shell/extensions/`.
pub const GNOME_BRIDGE_EXTENSION_UUID: &str = "clipboardx-bridge@gxszone.github.io";

/// Session D-Bus well-known bus name owned by the active GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_NAME: &str = "org.clipboardx.GnomeBridge";

/// Session D-Bus object path exported by the GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_PATH: &str = "/org/clipboardx/GnomeBridge";

/// Session D-Bus interface name exported by the GNOME Shell companion extension.
pub const GNOME_BRIDGE_DBUS_IFACE: &str = "org.clipboardx.GnomeBridge";

/// Monotonic revision of the embedded GNOME Shell extension bundle.
pub const GNOME_BRIDGE_EXTENSION_VERSION: u32 = 2;

/// Wire protocol version returned by `org.clipboardx.GnomeBridge.GetVersion()`.
pub const GNOME_BRIDGE_PROTOCOL_VERSION: u32 = 2;

/// Exact ASCII hex length of the 256-bit per-user GNOME bridge authentication token.
pub const GNOME_BRIDGE_TOKEN_HEX_LEN: usize = 64;

const GNOME_BRIDGE_TOKEN_FILENAME: &str = "gnome-bridge.token";

/// Embedded `metadata.json` targeting GNOME Shell 45 through 50 (ESM extension contract).
pub const GNOME_BRIDGE_METADATA_JSON: &str = r#"{
  "uuid": "clipboardx-bridge@gxszone.github.io",
  "name": "ClipboardX Wayland Bridge",
  "description": "Authenticated local user-session D-Bus bridge exposing Mutter clipboard selection and foreground window metadata to ClipboardX on GNOME Wayland.",
  "version": 2,
  "shell-version": ["45", "46", "47", "48", "49", "50"],
  "url": "https://github.com/GXSZone/ClipboardX"
}
"#;

/// Embedded `extension.js` adhering to GNOME Shell 45-50 ESM and extensions.gnome.org lifecycle rules.
///
/// Security, privacy, and stability guarantees:
/// - Every clipboard or window RPC (`ListMimeTypes`, `ReadMime`, `WriteSelection`, `Clear`,
///   `GetActiveWindow`, `ListRunningApps`) validates a `0o600` 64-hex-character session token loaded
///   asynchronously via `Gio.File.query_info_async` + `load_contents_async` (zero synchronous disk
///   I/O on GNOME Shell's main thread) using constant-time character comparison.
/// - `ClipboardChanged(generation)` broadcasts only a monotonic `u64` counter, never MIME lists or
///   password-manager hints, and suppresses signal broadcast on `confidential` writes.
/// - `WriteSelection` publishes the primary representation via `Meta.SelectionSourceMemory.new`
///   while retaining all multi-MIME entries (including `x-kde-passwordManagerHint`, `text/html`,
///   `text/rtf`, `text/uri-list`, and custom Linux formats) in memory until another client takes
///   selection ownership.
pub const GNOME_BRIDGE_EXTENSION_JS: &str = r#"import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Meta from 'gi://Meta';
import Shell from 'gi://Shell';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';

const BUS_NAME = 'org.clipboardx.GnomeBridge';
const OBJECT_PATH = '/org/clipboardx/GnomeBridge';
const PROTOCOL_VERSION = 2;
const TOKEN_HEX_LEN = 64;
const MAX_TRANSFER_BYTES = 32 * 1024 * 1024;
const MAX_MIME_LENGTH = 256;
const MAX_MIME_ENTRIES = 64;
const TRANSFER_TIMEOUT_MS = 1500;

const DBUS_INTERFACE_XML = `
<node>
  <interface name="org.clipboardx.GnomeBridge">
    <method name="GetVersion">
      <arg type="u" direction="out" name="version"/>
    </method>
    <method name="ListMimeTypes">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="as" direction="out" name="mime_types"/>
    </method>
    <method name="ReadMime">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="s" direction="in" name="mime_type"/>
      <arg type="u" direction="in" name="max_bytes"/>
      <arg type="ay" direction="out" name="data"/>
    </method>
    <method name="WriteSelection">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="s" direction="in" name="primary_mime"/>
      <arg type="a(say)" direction="in" name="entries"/>
      <arg type="b" direction="in" name="confidential"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="Clear">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="b" direction="out" name="ok"/>
    </method>
    <method name="GetActiveWindow">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="s" direction="out" name="app_name"/>
      <arg type="s" direction="out" name="wm_class"/>
      <arg type="s" direction="out" name="title"/>
      <arg type="b" direction="out" name="is_fullscreen"/>
      <arg type="u" direction="out" name="pid"/>
    </method>
    <method name="ListRunningApps">
      <arg type="s" direction="in" name="auth_token"/>
      <arg type="as" direction="out" name="apps"/>
    </method>
    <signal name="ClipboardChanged">
      <arg type="t" name="generation"/>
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

function isValidHexToken(token) {
    if (typeof token !== 'string' || token.length !== TOKEN_HEX_LEN) {
        return false;
    }
    for (let i = 0; i < TOKEN_HEX_LEN; i++) {
        const c = token.charCodeAt(i);
        const isDigit = c >= 0x30 && c <= 0x39;
        const isLowerHex = c >= 0x61 && c <= 0x66;
        const isUpperHex = c >= 0x41 && c <= 0x46;
        if (!isDigit && !isLowerHex && !isUpperHex) {
            return false;
        }
    }
    return true;
}

function constantTimeHexEquals(candidate, expected) {
    if (!isValidHexToken(candidate) || !isValidHexToken(expected)) {
        return false;
    }
    let diff = 0;
    for (let i = 0; i < TOKEN_HEX_LEN; i++) {
        const a = candidate.charCodeAt(i) | 0x20;
        const b = expected.charCodeAt(i) | 0x20;
        diff |= a ^ b;
    }
    return diff === 0;
}

function resolveBridgeTokenPath() {
    const runtimeDir = (GLib.getenv('XDG_RUNTIME_DIR') || '').trim();
    if (runtimeDir.length > 0) {
        return GLib.build_filenamev([runtimeDir, 'clipboardx', 'gnome-bridge.token']);
    }
    const stateHome = (GLib.getenv('XDG_STATE_HOME') || '').trim();
    if (stateHome.length > 0) {
        return GLib.build_filenamev([stateHome, 'clipboardx', 'gnome-bridge.token']);
    }
    const homeDir = (GLib.get_home_dir() || '').trim();
    if (homeDir.length > 0) {
        return GLib.build_filenamev([homeDir, '.local', 'state', 'clipboardx', 'gnome-bridge.token']);
    }
    return null;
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

function utf8LeadWidth(b) {
    if ((b & 0x80) === 0x00) {
        return 1;
    }
    if ((b & 0xe0) === 0xc0) {
        return 2;
    }
    if ((b & 0xf0) === 0xe0) {
        return 3;
    }
    if ((b & 0xf8) === 0xf0) {
        return 4;
    }
    return 1;
}

function trimUtf8Subarray(bytes, maxLen) {
    let end = Math.min(bytes.length, maxLen);
    if (end <= 0 || end >= bytes.length) {
        return bytes.subarray(0, Math.max(0, end));
    }
    if ((bytes[end] & 0xc0) !== 0x80) {
        return bytes.subarray(0, end);
    }
    let start = end - 1;
    let steps = 0;
    while (start > 0 && (bytes[start] & 0xc0) === 0x80 && steps < 3) {
        start -= 1;
        steps += 1;
    }
    if ((bytes[start] & 0xc0) === 0x80) {
        return bytes.subarray(0, start);
    }
    const needed = utf8LeadWidth(bytes[start]);
    if (start + needed <= end) {
        return bytes.subarray(0, start + needed);
    }
    return bytes.subarray(0, start);
}

export default class ClipboardXWaylandBridgeExtension extends Extension {
    enable() {
        this._generation = 0;
        this._cachedToken = null;
        this._concealingWrite = false;
        this._ownedSource = null;
        this._ownedOrder = [];
        this._ownedEntries = new Map();
        this._pendingCancellables = new Set();
        this._pendingTimeouts = new Set();
        this._dbusObject = null;
        this._busOwnerId = 0;
        this._ownerChangedId = 0;

        this._selection = global.display.get_selection();
        this._ownerChangedId = this._selection.connect(
            'owner-changed',
            (_selection, selectionType, selectionSource) => {
                if (selectionType !== Meta.SelectionType.SELECTION_CLIPBOARD) {
                    return;
                }
                if (this._ownedSource && selectionSource !== this._ownedSource) {
                    this._clearOwnedSelectionCache();
                }
                if (this._concealingWrite) {
                    return;
                }
                this._generation += 1;
                if (this._dbusObject) {
                    this._dbusObject.emit_signal(
                        'ClipboardChanged',
                        new GLib.Variant('(t)', [this._generation]),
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
        this._cachedToken = null;
        this._concealingWrite = false;
        this._clearOwnedSelectionCache();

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

    _clearOwnedSelectionCache() {
        this._ownedSource = null;
        this._ownedOrder = [];
        this._ownedEntries.clear();
    }

    _loadTokenFromDiskAsync(callback) {
        const tokenPath = resolveBridgeTokenPath();
        if (!tokenPath) {
            callback(null);
            return;
        }
        const file = Gio.File.new_for_path(tokenPath);
        const cancellable = new Gio.Cancellable();
        this._pendingCancellables.add(cancellable);

        file.query_info_async(
            'unix::mode,standard::size',
            Gio.FileQueryInfoFlags.NOFOLLOW_SYMLINKS,
            GLib.PRIORITY_DEFAULT,
            cancellable,
            (src, infoRes) => {
                try {
                    const info = src.query_info_finish(infoRes);
                    const mode = info.get_attribute_uint32('unix::mode');
                    const size = info.get_size();
                    if ((mode & 0o077) !== 0 || size <= 0 || size > 4096) {
                        this._pendingCancellables.delete(cancellable);
                        callback(null);
                        return;
                    }
                } catch (_err) {
                    this._pendingCancellables.delete(cancellable);
                    callback(null);
                    return;
                }

                file.load_contents_async(cancellable, (loadSrc, loadRes) => {
                    this._pendingCancellables.delete(cancellable);
                    try {
                        const [ok, contents] = loadSrc.load_contents_finish(loadRes);
                        if (!ok || !contents) {
                            callback(null);
                            return;
                        }
                        const decoded = new TextDecoder('utf-8').decode(toUint8Array(contents)).trim();
                        if (!isValidHexToken(decoded)) {
                            callback(null);
                            return;
                        }
                        this._cachedToken = decoded;
                        callback(decoded);
                    } catch (_err) {
                        callback(null);
                    }
                });
            },
        );
    }

    _authorizeInvocation(candidateToken, invocation, onAuthorized) {
        if (!isValidHexToken(candidateToken)) {
            invocation.return_dbus_error(
                `${BUS_NAME}.Error.Unauthorized`,
                'Missing or malformed session authentication token',
            );
            return;
        }
        if (this._cachedToken && constantTimeHexEquals(candidateToken, this._cachedToken)) {
            onAuthorized();
            return;
        }
        this._loadTokenFromDiskAsync(loaded => {
            if (loaded && constantTimeHexEquals(candidateToken, loaded)) {
                onAuthorized();
                return;
            }
            invocation.return_dbus_error(
                `${BUS_NAME}.Error.Unauthorized`,
                'Invalid session authentication token',
            );
        });
    }

    _currentMimeTypes() {
        if (!this._selection) {
            return [];
        }
        if (this._ownedSource && this._ownedOrder.length > 0) {
            return this._ownedOrder.slice(0, 256);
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

    ListMimeTypesAsync(params, invocation) {
        const [authToken] = params;
        this._authorizeInvocation(authToken, invocation, () => {
            invocation.return_value(new GLib.Variant('(as)', [this._currentMimeTypes()]));
        });
    }

    ReadMimeAsync(params, invocation) {
        const [authToken, mimeType, requestedMax] = params;
        this._authorizeInvocation(authToken, invocation, () => {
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

            if (this._ownedSource && this._ownedEntries.has(mimeType)) {
                const cachedBytes = this._ownedEntries.get(mimeType) || new Uint8Array(0);
                if (cachedBytes.length > boundedMax) {
                    if (mimeType.startsWith('text/') || mimeType === 'UTF8_STRING') {
                        invocation.return_value(
                            new GLib.Variant('(ay)', [trimUtf8Subarray(cachedBytes, boundedMax)]),
                        );
                    } else {
                        invocation.return_dbus_error(
                            `${BUS_NAME}.Error.TooLarge`,
                            'Clipboard payload exceeds maximum size limit',
                        );
                    }
                    return;
                }
                invocation.return_value(new GLib.Variant('(ay)', [cachedBytes]));
                return;
            }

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

            const transferCap = Math.min(boundedMax + 1, MAX_TRANSFER_BYTES + 1);
            try {
                this._selection.transfer_async(
                    Meta.SelectionType.SELECTION_CLIPBOARD,
                    mimeType,
                    transferCap,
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
                                        new GLib.Variant('(ay)', [trimUtf8Subarray(bytes, boundedMax)]),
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
        });
    }

    WriteSelectionAsync(params, invocation) {
        const [authToken, primaryMime, rawEntries, confidential] = params;
        this._authorizeInvocation(authToken, invocation, () => {
            if (!this._selection || !isValidMime(primaryMime) || !Array.isArray(rawEntries)) {
                invocation.return_value(new GLib.Variant('(b)', [false]));
                return;
            }
            if (rawEntries.length === 0 || rawEntries.length > MAX_MIME_ENTRIES) {
                invocation.return_value(new GLib.Variant('(b)', [false]));
                return;
            }

            const nextOrder = [];
            const nextMap = new Map();
            let totalBytes = 0;
            for (const pair of rawEntries) {
                if (!Array.isArray(pair) || pair.length !== 2) {
                    continue;
                }
                const [mime, rawData] = pair;
                if (!isValidMime(mime)) {
                    continue;
                }
                const bytes = toUint8Array(rawData);
                if (bytes.length > MAX_TRANSFER_BYTES || totalBytes + bytes.length > MAX_TRANSFER_BYTES) {
                    invocation.return_value(new GLib.Variant('(b)', [false]));
                    return;
                }
                totalBytes += bytes.length;
                if (!nextMap.has(mime)) {
                    nextOrder.push(mime);
                }
                nextMap.set(mime, bytes);
            }

            const primaryBytes = nextMap.get(primaryMime);
            if (!primaryBytes) {
                invocation.return_value(new GLib.Variant('(b)', [false]));
                return;
            }

            try {
                const payload = GLib.Bytes.new(primaryBytes);
                const source = Meta.SelectionSourceMemory.new(primaryMime, payload);
                this._ownedSource = source;
                this._ownedOrder = nextOrder;
                this._ownedEntries = nextMap;
                this._concealingWrite = Boolean(confidential);
                try {
                    this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
                } finally {
                    this._concealingWrite = false;
                }
                invocation.return_value(new GLib.Variant('(b)', [true]));
            } catch (_err) {
                this._clearOwnedSelectionCache();
                invocation.return_value(new GLib.Variant('(b)', [false]));
            }
        });
    }

    ClearAsync(params, invocation) {
        const [authToken] = params;
        this._authorizeInvocation(authToken, invocation, () => {
            if (!this._selection) {
                invocation.return_value(new GLib.Variant('(b)', [false]));
                return;
            }
            try {
                this._clearOwnedSelectionCache();
                const empty = GLib.Bytes.new(new Uint8Array(0));
                const source = Meta.SelectionSourceMemory.new('text/plain;charset=utf-8', empty);
                this._concealingWrite = true;
                try {
                    this._selection.set_owner(Meta.SelectionType.SELECTION_CLIPBOARD, source);
                } finally {
                    this._concealingWrite = false;
                }
                invocation.return_value(new GLib.Variant('(b)', [true]));
            } catch (_err) {
                invocation.return_value(new GLib.Variant('(b)', [false]));
            }
        });
    }

    GetActiveWindowAsync(params, invocation) {
        const [authToken] = params;
        this._authorizeInvocation(authToken, invocation, () => {
            try {
                const win = global.display.focus_window;
                if (!win) {
                    invocation.return_value(
                        new GLib.Variant('(sssbu)', ['', '', '', false, 0]),
                    );
                    return;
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
                invocation.return_value(
                    new GLib.Variant('(sssbu)', [appName, wmClass, title, isFullscreen, pid]),
                );
            } catch (_err) {
                invocation.return_value(
                    new GLib.Variant('(sssbu)', ['', '', '', false, 0]),
                );
            }
        });
    }

    ListRunningAppsAsync(params, invocation) {
        const [authToken] = params;
        this._authorizeInvocation(authToken, invocation, () => {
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

            invocation.return_value(new GLib.Variant('(as)', [result.slice(0, 128)]));
        });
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

/// Resolves the private `0o600` session authentication token path shared between ClipboardX and
/// the GNOME Shell companion bridge (`$XDG_RUNTIME_DIR/clipboardx/gnome-bridge.token`, falling
/// back to `$XDG_STATE_HOME/clipboardx/gnome-bridge.token` or
/// `$HOME/.local/state/clipboardx/gnome-bridge.token`).
pub fn resolve_gnome_bridge_token_path_from_env(
    xdg_runtime_dir: Option<&str>,
    xdg_state_home: Option<&str>,
    home: Option<&str>,
) -> Option<PathBuf> {
    if let Some(runtime) = xdg_runtime_dir.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(runtime)
                .join("clipboardx")
                .join(GNOME_BRIDGE_TOKEN_FILENAME),
        );
    }
    if let Some(state_home) = xdg_state_home.map(str::trim).filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(state_home)
                .join("clipboardx")
                .join(GNOME_BRIDGE_TOKEN_FILENAME),
        );
    }
    let home_dir = home.map(str::trim).filter(|s| !s.is_empty())?;
    Some(
        PathBuf::from(home_dir)
            .join(".local")
            .join("state")
            .join("clipboardx")
            .join(GNOME_BRIDGE_TOKEN_FILENAME),
    )
}

/// Resolves the active user's GNOME bridge session token path from environment variables.
pub fn default_gnome_bridge_token_path() -> Option<PathBuf> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok();
    let state = std::env::var("XDG_STATE_HOME").ok();
    let home = std::env::var("HOME").ok();
    resolve_gnome_bridge_token_path_from_env(runtime.as_deref(), state.as_deref(), home.as_deref())
}

/// Returns `true` when `token` is a well-formed 64-character ASCII hexadecimal token.
pub fn is_valid_gnome_bridge_token(token: &str) -> bool {
    token.len() == GNOME_BRIDGE_TOKEN_HEX_LEN && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Compares two 64-character hexadecimal GNOME bridge session tokens in constant time
/// (case-insensitively across ASCII hex digits).
pub fn constant_time_token_eq(candidate: &str, expected: &str) -> bool {
    if !is_valid_gnome_bridge_token(candidate) || !is_valid_gnome_bridge_token(expected) {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in candidate.as_bytes().iter().zip(expected.as_bytes()) {
        diff |= (a | 0x20) ^ (b | 0x20);
    }
    diff == 0
}

/// Reads and validates an existing `0o600` 64-hex-character GNOME bridge token from `path`.
pub fn read_gnome_bridge_token_at(path: &Path) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > 4096 {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if !is_private_portal_token_mode(meta.permissions().mode()) {
            return None;
        }
    }
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    is_valid_gnome_bridge_token(trimmed).then(|| trimmed.to_ascii_lowercase())
}

fn generate_random_hex_token() -> io::Result<String> {
    let mut bytes = [0u8; GNOME_BRIDGE_TOKEN_HEX_LEN / 2];
    #[cfg(unix)]
    {
        let mut urandom = File::open("/dev/urandom")?;
        urandom.read_exact(&mut bytes)?;
    }
    #[cfg(not(unix))]
    {
        let seed = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        for (idx, slot) in bytes.iter_mut().enumerate() {
            *slot = ((seed >> ((idx % 16) * 8)) as u8) ^ (idx as u8).wrapping_mul(0x9E);
        }
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(GNOME_BRIDGE_TOKEN_HEX_LEN);
    for byte in bytes {
        out.push(char::from(HEX[usize::from(byte >> 4)]));
        out.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    Ok(out)
}

/// Ensures a valid `0o600` 256-bit GNOME bridge authentication token exists at `path`, reusing
/// an existing private token or atomically creating a fresh one with `0o700` parent permissions.
pub fn ensure_or_create_gnome_bridge_token_at(path: &Path) -> io::Result<String> {
    if let Some(existing) = read_gnome_bridge_token_at(path) {
        return Ok(existing);
    }
    let fresh = generate_random_hex_token()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let tmp_path = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut opts = OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    if let Err(err) = file
        .write_all(fresh.as_bytes())
        .and_then(|()| file.sync_all())
    {
        drop(file);
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(fresh)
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
        default_gnome_bridge_token_path, ensure_or_create_gnome_bridge_token_at,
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
        let mut cmd = Command::new("gnome-extensions");
        cbx_platform_shared::apply_clean_room_external_child_env(&mut cmd);
        let Ok(mut child) = cmd
            .args(["enable", GNOME_BRIDGE_EXTENSION_UUID])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return (false, true);
        };

        let stderr_reader = child.stderr.take().and_then(|stderr_pipe| {
            thread::Builder::new()
                .name("cbx-gnome-ext-stderr".to_owned())
                .spawn(move || {
                    use std::io::Read;
                    let mut raw = Vec::new();
                    let _ = stderr_pipe.take(16 * 1024).read_to_end(&mut raw);
                    String::from_utf8_lossy(&raw).into_owned()
                })
                .ok()
        });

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

        let stderr_text = stderr_reader
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let Some(exit_status) = status else {
            return (false, true);
        };
        classify_gnome_extensions_enable_result(exit_status.success(), &stderr_text)
    }

    pub(crate) fn install_and_enable_gnome_bridge_extension(
        is_bridge_active: impl Fn() -> bool,
    ) -> Result<CompanionBridgeInstallReport, PlatformError> {
        if let Some(token_path) = default_gnome_bridge_token_path() {
            let _ = ensure_or_create_gnome_bridge_token_at(&token_path);
        }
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
    fn embedded_extension_metadata_and_script_match_gnome_45_to_50_v2_contract() {
        assert_eq!(GNOME_BRIDGE_EXTENSION_VERSION, 2);
        assert_eq!(GNOME_BRIDGE_PROTOCOL_VERSION, 2);
        assert!(GNOME_BRIDGE_METADATA_JSON.contains(GNOME_BRIDGE_EXTENSION_UUID));
        assert!(GNOME_BRIDGE_METADATA_JSON.contains("\"version\": 2"));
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
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("PROTOCOL_VERSION = 2"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("WriteSelectionAsync"));
        assert!(!GNOME_BRIDGE_EXTENSION_JS.contains("WriteMime"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("load_contents_async"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("constantTimeHexEquals"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("ReadMimeAsync"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("transfer_async"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("transferCap"));
        assert!(!GNOME_BRIDGE_EXTENSION_JS.contains("mimeType,\n                    -1,"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("trimUtf8Subarray"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("Meta.SelectionSourceMemory.new"));
        assert!(GNOME_BRIDGE_EXTENSION_JS.contains("unown_name"));
    }

    #[test]
    fn counterexample_gnome_bridge_token_enforces_0600_permissions_and_constant_time_match() {
        let dir = unique_temp_dir("token");
        let token_path = dir.join("clipboardx").join("gnome-bridge.token");

        let created = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
        assert_eq!(created.len(), GNOME_BRIDGE_TOKEN_HEX_LEN);
        assert!(is_valid_gnome_bridge_token(&created));

        // Second call reuses the exact same private session token idempotently.
        let reused = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
        assert_eq!(created, reused);
        assert!(constant_time_token_eq(
            &created,
            &created.to_ascii_uppercase()
        ));
        assert!(!constant_time_token_eq(
            &created,
            "0000000000000000000000000000000000000000000000000000000000000000"
        ));

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&token_path, fs::Permissions::from_mode(0o644)).unwrap();
            // World-readable token MUST be rejected by `read_gnome_bridge_token_at` and rotated
            // back to strict `0o600` by `ensure_or_create_gnome_bridge_token_at`.
            assert_eq!(read_gnome_bridge_token_at(&token_path), None);
            let rotated = ensure_or_create_gnome_bridge_token_at(&token_path).unwrap();
            let mode = fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            assert!(is_valid_gnome_bridge_token(&rotated));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn counterexample_token_path_resolution_matches_gjs_xdg_fallback_order() {
        assert_eq!(
            resolve_gnome_bridge_token_path_from_env(
                Some("/run/user/1000"),
                Some("/custom/state"),
                Some("/home/alice")
            ),
            Some(PathBuf::from(
                "/run/user/1000/clipboardx/gnome-bridge.token"
            ))
        );
        assert_eq!(
            resolve_gnome_bridge_token_path_from_env(
                Some("  "),
                Some("/custom/state"),
                Some("/home/alice")
            ),
            Some(PathBuf::from("/custom/state/clipboardx/gnome-bridge.token"))
        );
        assert_eq!(
            resolve_gnome_bridge_token_path_from_env(None, None, Some("/home/alice")),
            Some(PathBuf::from(
                "/home/alice/.local/state/clipboardx/gnome-bridge.token"
            ))
        );
        assert_eq!(
            resolve_gnome_bridge_token_path_from_env(None, None, None),
            None
        );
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

        fs::write(ext_dir.join("extension.js"), "// older revision").unwrap();
        assert_eq!(
            inspect_gnome_extension_files(&ext_dir),
            GnomeExtensionDiskState::InstalledOutdated
        );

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
