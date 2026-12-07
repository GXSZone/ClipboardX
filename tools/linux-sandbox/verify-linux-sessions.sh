#!/usr/bin/env bash
# Verifies ClipboardX native startup, encrypted database bootstrap, KSNI D-Bus tray
# initialization, and full window close/reopen lifecycle across isolated X11 (Xvfb)
# and headless Wayland (Weston) sessions.

set -euo pipefail

BIN_PATH="${1:-./target/debug/clipboardx}"
if [[ ! -x "$BIN_PATH" ]]; then
  echo "error: executable not found at $BIN_PATH" >&2
  exit 1
fi

WORK_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/cbx-linux-sessions.XXXXXX")"
cleanup() {
  rm -rf "$WORK_ROOT"
}
trap cleanup EXIT

echo "[1/2] Running X11 session smoke test (Xvfb + D-Bus + Lavapipe)..."
X11_DATA="$WORK_ROOT/x11-data"
dbus-run-session -- xvfb-run -a env \
  LIBGL_ALWAYS_SOFTWARE=1 \
  WAYLAND_DISPLAY="" \
  XDG_SESSION_TYPE=x11 \
  "$BIN_PATH" --smoke-test --data-dir "$X11_DATA"
test -f "$X11_DATA/history.db"
echo "X11 smoke test passed."

if command -v weston >/dev/null 2>&1; then
  echo "[2/2] Running headless Wayland session smoke test (Weston + D-Bus + Lavapipe)..."
  WL_RUNTIME="$WORK_ROOT/xdg-runtime"
  WL_DATA="$WORK_ROOT/wayland-data"
  mkdir -p "$WL_RUNTIME"
  chmod 0700 "$WL_RUNTIME"

  dbus-run-session -- bash -c '
    set -euo pipefail
    export XDG_RUNTIME_DIR="$1"
    export XDG_SESSION_TYPE=wayland
    export LIBGL_ALWAYS_SOFTWARE=1
    weston --backend=headless-backend.so --socket=cbx-wl-0 --idle-time=0 >/dev/null 2>&1 &
    WESTON_PID=$!
    trap "kill $WESTON_PID >/dev/null 2>&1 || true" EXIT
    for _ in $(seq 1 40); do
      if [[ -S "$XDG_RUNTIME_DIR/cbx-wl-0" ]]; then
        break
      fi
      sleep 0.1
    done
    export WAYLAND_DISPLAY=cbx-wl-0
    unset DISPLAY
    "$2" --smoke-test --data-dir "$3"
    test -f "$3/history.db"
  ' _ "$WL_RUNTIME" "$BIN_PATH" "$WL_DATA"
  echo "Wayland smoke test passed."
else
  echo "[2/2] Weston not installed; skipping headless Wayland session check."
fi
