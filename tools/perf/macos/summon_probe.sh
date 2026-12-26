#!/bin/bash
# Summon/hide latency and memory probe for an isolated ClipboardX instance on macOS.
#
#   tools/perf/macos/summon_probe.sh <clipboardx-binary> <out-dir> [capsule|autohide] [cycles] [idle_s]
#
# Design invariants:
# - Seeds the isolated SQLite database offline via `probe_common.py` (never writes to pbcopy).
# - Zero silent retries: every summon/hide runs exactly once; any lost toggle, timeout, or
#   invalid first frame is recorded as FAIL in `attempts.tsv` and exits non-zero.
# - Always cleans up the probe process and throwaway bundle via `trap`.
set -u
BIN="$1"; OUT="$(mkdir -p "$2" && cd "$2" && pwd -P)"; MODE="${3:-capsule}"; CYCLES="${4:-20}"; IDLE="${5:-300}"
MARKER_HEX="${CLIPBOARDX_PROBE_MARKER_HEX:-#FF00AA}"
HERE="$(cd "$(dirname "$0")" && pwd -P)"
PERF_ROOT="$(cd "$HERE/.." && pwd -P)"
RUN="$OUT/run"; APP="$RUN/ClipboardX.app"; EXE="$APP/Contents/MacOS/ClipboardX"; DATA="$RUN/data"
PROBE="$RUN/probe"
EV="$OUT/events.tsv"; ATTEMPTS="$OUT/attempts.tsv"; TIMING="$OUT/timeline.tsv"
FAILURES=0

pid() { pgrep -f "^$EXE --background" | head -1; }

cleanup() {
  local p
  p=$(pid)
  if [ -n "$p" ]; then
    kill "$p" 2>/dev/null || true
    sleep 2
    p=$(pid)
    [ -n "$p" ] && kill -9 "$p" 2>/dev/null || true
  fi
  rm -rf "$RUN"
}
trap cleanup EXIT INT TERM

rm -rf "$RUN"; mkdir -p "$APP/Contents/MacOS" "$DATA"
swiftc -O -framework ScreenCaptureKit -framework CoreGraphics -framework ApplicationServices \
  "$HERE/probe.swift" -o "$PROBE" || { echo "swiftc failed"; exit 1; }
cp "$BIN" "$EXE"
cat > "$APP/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleName</key><string>ClipboardX</string>
<key>CFBundleIdentifier</key><string>dev.clipboardx.perfprobe</string>
<key>CFBundleExecutable</key><string>ClipboardX</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
<key>NSHighResolutionCapable</key><true/>
</dict></plist>
EOF
codesign --force --deep --sign - "$APP" >/dev/null 2>&1
BLUR=dock_right_capsule; [ "$MODE" = autohide ] && BLUR=auto_hide
cat > "$DATA/config.toml" <<EOF
toggle_hotkey = "Ctrl+Alt+Shift+F9"
compact_hotkey = "Ctrl+Alt+Shift+F10"
pause_hotkey = "Ctrl+Alt+Shift+F11"
queue_paste_hotkey = "Ctrl+Alt+Shift+F12"
launch_at_startup = false
blur_behavior = "$BLUR"
EOF

# Bootstrap schema v4 and seed synthetic rows offline (zero pasteboard writes).
"$EXE" --smoke-test --data-dir "$DATA" >/dev/null 2>&1 || { echo "smoke bootstrap failed"; exit 1; }
python3 "$PERF_ROOT/probe_common.py" --seed-db "$DATA/history.db" --count 50 --marker-hex "$MARKER_HEX" >/dev/null || {
  echo "offline seed failed"; exit 1;
}

: > "$EV"
printf 'attempt_id\tkind\tstatus\treason\tt_send_us\tmap_ms\tvalid_frame_ms\tinput_ready_ms\tlost_toggle\texpected_marker\tobserved_marker\tpage_reads\n' > "$ATTEMPTS"
printf 'attempt_id\tkind\tstate\tmap_ms\tfirst_capture_verdict\tvalid_frame_ms\tt_send_us\tmap_us\tcapture_started_us\tcapture_completed_us\tclassified_us\tprobe_exit\n' > "$TIMING"
log() { printf '%s\n' "$*" | tee -a "$EV"; }

PERMS=$("$PROBE" perms)
TRIGGER=cmd
echo "$PERMS" | grep -q "post_events=true" && TRIGGER=key
log "start mode=$MODE trigger=$TRIGGER $PERMS marker=$MARKER_HEX"
START=$(date +%s)

sample() {
  local p fp top
  p=$(pid); [ -n "$p" ] || { log "mem $1 not-running"; return; }
  fp=$(vmmap --summary "$p" 2>/dev/null | awk '/^Physical footprint:/ {print $3; exit}')
  top=$(top -l 1 -pid "$p" -stats mem,cmprs,pageins 2>/dev/null | tail -1 | tr -s ' ')
  log "mem $(( $(date +%s) - START )) $1 footprint=$fp mem_cmprs_pageins=[$top]"
}

flip_once() {
  local expect="$1" label="$2" t_send r status reason map_ms frame_ms obs lost rc=0 target
  target=$(pid)
  if [ -z "$target" ]; then
    r=$'missing_process\ttimeout\tmissing_process\tna\tna\tna\tna\tna\tna'
    rc=1
  elif [ "$TRIGGER" = key ]; then
    r=$("$PROBE" flip 2500 "$target" key "$MARKER_HEX" 2> "$OUT/frames-$expect-$label.tsv") || rc=$?
  else
    r=$("$PROBE" flip 2500 "$target" cmd "$MARKER_HEX" "$EXE" --toggle --data-dir "$DATA" 2> "$OUT/frames-$expect-$label.tsv") || rc=$?
  fi
  log "lat $expect $label $r"
  printf '%s\t%s\t%s\t%s\n' "$label" "$expect" "$r" "$rc" >> "$TIMING"
  map_ms=$(printf '%s' "$r" | awk -F'\t' '{print $2}')
  obs=$(printf '%s' "$r" | awk -F'\t' '{print $3}')
  frame_ms=$(printf '%s' "$r" | awk -F'\t' '{print $4}')
  t_send=$(printf '%s' "$r" | awk -F'\t' '{print $5}')
  status="FAIL"; reason="unexpected_state"; lost=1
  if [ "$expect" = "show" ]; then
    case "$r" in
      shown*$'\t'valid_marker*) status="PASS"; reason="ok"; lost=0 ;;
      shown*$'\t'metadata_only*) status="FAIL"; reason="unverified_first_frame_no_screen_capture"; lost=0 ;;
      shown*) status="FAIL"; reason="${obs:-unverified_first_frame}"; lost=0 ;;
      *) status="FAIL"; reason="lost_toggle"; lost=1 ;;
    esac
  else
    case "$r" in
      hidden*) status="PASS"; reason="unmapped_only_target_receipt_unmeasured"; lost=0 ;;
      *) status="FAIL"; reason="hide_timeout"; lost=1 ;;
    esac
  fi
  if [ "$rc" -ne 0 ] && [ "$status" = "PASS" ]; then
    status="FAIL"; reason="probe_exit_$rc"
  fi
  [ "$status" != "PASS" ] && FAILURES=$((FAILURES + 1))
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\tna\t%s\t%s\t%s\tna\n' \
    "$label" "$expect" "$status" "$reason" "${t_send:-na}" "${map_ms:-na}" "${frame_ms:-na}" "$lost" "$MARKER_HEX" "${obs:-none}" >> "$ATTEMPTS"
}

CLIPBOARDX_PERF_TRACE="$OUT/trace.tsv" \
  open -n -g --env CLIPBOARDX_PERF_TRACE="$OUT/trace.tsv" \
  "$APP" --args --background --data-dir "$DATA"
sleep 6; sample boot+6s
flip_once show calibrate; sleep 0.6; flip_once hide calibrate; sleep 1.0
for i in $(seq 1 "$CYCLES"); do
  flip_once show "cycle$i"; sleep 0.4; flip_once hide "cycle$i"; sleep 1.0
done
sample after-cycles
if [ "$IDLE" -gt 0 ]; then
  sleep $(( IDLE < 30 ? IDLE : 30 )); sample hidden+30s
  if [ "$IDLE" -gt 30 ]; then sleep $(( IDLE - 30 )); sample "idle+${IDLE}s"; fi
  flip_once show "after-idle-${IDLE}s"; sleep 0.4; sample visible-after-idle
  flip_once hide "after-idle-${IDLE}s"
  sleep 10; sample final-hidden+10s
fi
log "SUMMARY failures=$FAILURES"
[ "$FAILURES" -eq 0 ]
