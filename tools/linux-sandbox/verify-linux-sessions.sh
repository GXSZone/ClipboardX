#!/usr/bin/env bash
# Verifies ClipboardX native startup, encrypted database bootstrap, KSNI D-Bus tray
# initialization, full window close/reopen lifecycle across isolated X11 (Xvfb) and
# headless Wayland (Weston X11-nested software compositor with wl_seat) sessions, and
# the zero-GPU thin daemon (`clipboardx-daemon`) dual-process RSS & zero-driver-load guarantees.

set -euo pipefail

BIN_PATH="${1:-./target/debug/clipboardx}"
if [[ ! -x "$BIN_PATH" ]]; then
  echo "error: executable not found at $BIN_PATH" >&2
  exit 1
fi

DAEMON_BIN="$(dirname "$BIN_PATH")/clipboardx-daemon"
if [[ ! -x "$DAEMON_BIN" ]]; then
  echo "error: zero-GPU thin daemon executable not found at $DAEMON_BIN" >&2
  exit 1
fi

WORK_ROOT="$(mktemp -d "${TMPDIR:-/tmp}/cbx-linux-sessions.XXXXXX")"
cleanup() {
  rm -rf "$WORK_ROOT"
}
trap cleanup EXIT

echo "[1/3] Running X11 single-process smoke test (Xvfb + D-Bus + native 2D MIT-SHM, zero Vulkan)..."
X11_DATA="$WORK_ROOT/x11-data"
dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" env \
  GPUI_WGPU_BACKENDS=vulkan \
  VK_DRIVER_FILES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
  VK_ICD_FILENAMES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
  CLIPBOARDX_SINGLE_PROCESS=1 \
  WAYLAND_DISPLAY="" \
  XDG_SESSION_TYPE=x11 \
  "$BIN_PATH" --smoke-test --data-dir "$X11_DATA"
test -f "$X11_DATA/history.db"
echo "X11 smoke test passed."

if command -v weston >/dev/null 2>&1; then
  echo "[2/3] Running headless Wayland single-process + zero-GPU thin-daemon smoke tests (Weston + wl_seat + D-Bus)..."
  WL_RUNTIME="$WORK_ROOT/xdg-runtime"
  WL_DATA="$WORK_ROOT/wayland-data"
  DAEMON_DATA="$WORK_ROOT/daemon-data"
  WL_LOG="$WORK_ROOT/weston.log"
  DAEMON_ERR="$WORK_ROOT/daemon-smoke.stderr"
  mkdir -p "$WL_RUNTIME"
  chmod 0700 "$WL_RUNTIME"

  # Host Weston inside an isolated 24-bit Xvfb screen with `--backend=x11-backend.so --use-pixman`
  # so the compositor exposes a real `wl_seat` (keyboard + pointer) and `xdg_wm_base` without GPU
  # hardware or seatd/logind permissions, then strip `DISPLAY` from ClipboardX so GPUI connects
  # strictly as a pure native Wayland client.
  dbus-run-session -- xvfb-run -a -s "-screen 0 1280x800x24" bash -c '
    set -euo pipefail
    export XDG_RUNTIME_DIR="$1"
    BIN="$2"
    DAEMON_BIN="$3"
    WL_DATA="$4"
    WL_LOG="$5"
    DAEMON_DATA="$6"
    DAEMON_ERR="$7"

    weston --no-config --backend=x11-backend.so --use-pixman --socket=cbx-wl-0 --idle-time=0 >"$WL_LOG" 2>&1 &
    WESTON_PID=$!
    trap "kill $WESTON_PID >/dev/null 2>&1 || true" EXIT
    for _ in $(seq 1 50); do
      if [[ -S "$XDG_RUNTIME_DIR/cbx-wl-0" ]]; then
        break
      fi
      if ! kill -0 "$WESTON_PID" >/dev/null 2>&1; then
        echo "error: weston exited prematurely before creating Wayland socket:" >&2
        cat "$WL_LOG" >&2 || true
        exit 1
      fi
      sleep 0.1
    done
    if [[ ! -S "$XDG_RUNTIME_DIR/cbx-wl-0" ]]; then
      echo "error: timed out waiting for Wayland socket $XDG_RUNTIME_DIR/cbx-wl-0:" >&2
      cat "$WL_LOG" >&2 || true
      exit 1
    fi

    if ! env -u DISPLAY \
      WAYLAND_DISPLAY=cbx-wl-0 \
      XDG_SESSION_TYPE=wayland \
      GPUI_WGPU_BACKENDS=vulkan \
      VK_DRIVER_FILES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
      VK_ICD_FILENAMES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
      CLIPBOARDX_SINGLE_PROCESS=1 \
      "$BIN" --smoke-test --data-dir "$WL_DATA"; then
      echo "error: Wayland single-process smoke test failed; weston compositor log:" >&2
      cat "$WL_LOG" >&2 || true
      exit 1
    fi
    test -f "$WL_DATA/history.db"
    echo "Wayland single-process smoke test passed."

    echo "[3/3] Running Wayland zero-GPU thin-daemon (clipboardx-daemon) smoke & RSS gate..."
    # Flush newly compiled binaries out of kernel dirty page cache so smaps reflects an installed
    # on-disk executable (zero PageDirty) rather than an unflushed build artifact.
    sync "$DAEMON_BIN" "$BIN" 2>/dev/null || sync || true
    : >"$DAEMON_ERR"
    env -u DISPLAY \
      WAYLAND_DISPLAY=cbx-wl-0 \
      XDG_SESSION_TYPE=wayland \
      GPUI_WGPU_BACKENDS=vulkan \
      VK_DRIVER_FILES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
      VK_ICD_FILENAMES=/nonexistent/cbx-shm-must-not-load-vulkan.json \
      CLIPBOARDX_DAEMON_SMOKE_HOLD_MS=2500 \
      "$DAEMON_BIN" --daemon-smoke-test --data-dir "$DAEMON_DATA" 2>"$DAEMON_ERR" &
    DAEMON_PID=$!

    IDLE_SEEN=0
    for _ in $(seq 1 200); do
      if grep -q "CLIPBOARDX_DAEMON_SMOKE_IDLE pid=" "$DAEMON_ERR" 2>/dev/null; then
        IDLE_SEEN=1
        break
      fi
      if ! kill -0 "$DAEMON_PID" >/dev/null 2>&1; then
        break
      fi
      sleep 0.1
    done

    if [[ "$IDLE_SEEN" -ne 1 ]]; then
      echo "error: thin daemon never reached idle marker during smoke test:" >&2
      cat "$DAEMON_ERR" >&2 || true
      cat "$WL_LOG" >&2 || true
      wait "$DAEMON_PID" || true
      exit 1
    fi

    if [[ -r "/proc/$DAEMON_PID/status" ]]; then
      echo "--- Zero-GPU thin daemon post-UI-worker-exit /proc/$DAEMON_PID/status ---"
      grep -E "^(VmRSS|RssAnon|RssFile|RssShmem|VmSwap|Threads):" "/proc/$DAEMON_PID/status" || true
      if [[ -r "/proc/$DAEMON_PID/smaps_rollup" ]]; then
        grep -E "^(Pss|Private_Dirty|Private_Clean):" "/proc/$DAEMON_PID/smaps_rollup" || true
      fi
      RSS_KB="$(awk "/^VmRSS:/ {print \$2}" "/proc/$DAEMON_PID/status" || echo 0)"
      ANON_KB="$(awk "/^RssAnon:/ {print \$2}" "/proc/$DAEMON_PID/status" || echo 0)"
      echo "Measured zero-GPU thin daemon standby: VmRSS=${RSS_KB} kB, RssAnon=${ANON_KB} kB"
      # Guard against linking or dlopen-ing GPU, display-toolkit, or font libraries in clipboardx-daemon.
      if [[ -r "/proc/$DAEMON_PID/maps" ]]; then
        if grep -E "libvulkan|libEGL|libGL\.so|libLLVM|libfontconfig|libfreetype|libwayland|libxkbcommon" "/proc/$DAEMON_PID/maps" >/dev/null 2>&1; then
          echo "error: zero-GPU thin daemon unexpectedly mapped GPU/display/font libraries:" >&2
          grep -E "libvulkan|libEGL|libGL\.so|libLLVM|libfontconfig|libfreetype|libwayland|libxkbcommon" "/proc/$DAEMON_PID/maps" >&2 || true
          wait "$DAEMON_PID" || true
          exit 1
        fi
      fi
      if [[ -z "${CBX_MAX_ANON_KB:-}" ]]; then
        CBX_MAX_ANON_KB=4096
      fi
      if [[ -z "${CBX_MAX_RSS_KB:-}" ]]; then
        if [[ "$BIN" == *"/release/"* ]]; then
          CBX_MAX_RSS_KB=10240
        else
          CBX_MAX_RSS_KB=36864
        fi
      fi
      if [[ "$ANON_KB" -gt "$CBX_MAX_ANON_KB" ]]; then
        echo "error: thin daemon RssAnon ${ANON_KB} kB exceeded ${CBX_MAX_ANON_KB} kB gate" >&2
        wait "$DAEMON_PID" || true
        exit 1
      fi
      if [[ "$RSS_KB" -gt "$CBX_MAX_RSS_KB" ]]; then
        echo "error: thin daemon VmRSS ${RSS_KB} kB exceeded ${CBX_MAX_RSS_KB} kB gate" >&2
        if [[ -r "/proc/$DAEMON_PID/smaps" ]]; then
          echo "--- Top resident VMAs in /proc/$DAEMON_PID/smaps ---" >&2
          awk "/^[0-9a-f]+-[0-9a-f]+ / {hdr=\$0; rss=0; pd=0; an=0} /^Rss:/ {rss=\$2} /^Private_Dirty:/ {pd=\$2} /^Anonymous:/ {an=\$2} /^VmFlags:/ {if (rss >= 128) printf \"%8d kB (pd=%d an=%d) %s\\n\", rss, pd, an, hdr}" "/proc/$DAEMON_PID/smaps" | sort -nr | head -n 20 >&2 || true
        fi
        wait "$DAEMON_PID" || true
        exit 1
      fi
    fi

    if ! wait "$DAEMON_PID"; then
      echo "error: thin daemon smoke test exited with failure:" >&2
      cat "$DAEMON_ERR" >&2 || true
      exit 1
    fi
    test -f "$DAEMON_DATA/history.db"
    echo "--- UI worker WgpuRenderer timing logs ---"
    grep -hE "WgpuContext|WgpuRenderer|thin daemon initialized" "$DAEMON_DATA"/logs/*.log 2>/dev/null || true
    echo "Zero-GPU thin daemon dual-process smoke & RSS gate passed."
  ' _ "$WL_RUNTIME" "$BIN_PATH" "$DAEMON_BIN" "$WL_DATA" "$WL_LOG" "$DAEMON_DATA" "$DAEMON_ERR"
else
  echo "[2/3] Weston not installed; skipping headless Wayland & thin-daemon session checks."
fi
