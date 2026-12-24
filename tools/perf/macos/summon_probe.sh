#!/bin/bash
# Summon/hide latency and memory probe for an isolated ClipboardX instance on macOS.
#
#   tools/perf/macos/summon_probe.sh <clipboardx-binary> <out-dir> [capsule|autohide] [cycles] [idle_s]
#
# Builds a throwaway .app around the binary (own bundle id, data directory and
# Ctrl+Opt+Shift+F9..F12 hotkeys), runs it single-process, and records:
# - summon/hide: hotkey (if this process has Accessibility permission) or `--toggle` -> the
#   panel window being ordered on/off screen (see probe.swift);
# - memory: physical footprint (vmmap), compressed memory and pageins (top);
# - stage timestamps from CLIPBOARDX_PERF_TRACE in <out>/trace.tsv.
# The macOS pasteboard is shared with the user session: run only on a dedicated machine or VM.
set -u
BIN="$1"; OUT="$(mkdir -p "$2" && cd "$2" && pwd -P)"; MODE="${3:-capsule}"; CYCLES="${4:-20}"; IDLE="${5:-300}"
HERE="$(cd "$(dirname "$0")" && pwd -P)"
RUN="$OUT/run"; APP="$RUN/ClipboardX.app"; EXE="$APP/Contents/MacOS/ClipboardX"; DATA="$RUN/data"
PROBE="$RUN/probe"
rm -rf "$RUN"; mkdir -p "$APP/Contents/MacOS" "$DATA"
swiftc -O "$HERE/probe.swift" -o "$PROBE" 2>/dev/null || { echo "swiftc failed"; exit 1; }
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
EV="$OUT/events.tsv"; : > "$EV"
log() { printf '%s\n' "$*" | tee -a "$EV"; }
TRIGGER=cmd
"$PROBE" perms | grep -q "post_events=true" && TRIGGER=key
log "start mode=$MODE trigger=$TRIGGER $("$PROBE" perms)"
START=$(date +%s)
pid() { pgrep -f "^$EXE --background" | head -1; }
sample() {
  local p fp top
  p=$(pid); [ -n "$p" ] || { log "mem $1 not-running"; return; }
  fp=$(vmmap --summary "$p" 2>/dev/null | awk '/^Physical footprint:/ {print $3; exit}')
  top=$(top -l 1 -pid "$p" -stats mem,cmprs,pageins 2>/dev/null | tail -1 | tr -s ' ')
  log "mem $(( $(date +%s) - START )) $1 footprint=$fp mem_cmprs_pageins=[$top]"
}
flip() {
  if [ "$TRIGGER" = key ]; then "$PROBE" flip 5000 key
  else "$PROBE" flip 5000 cmd "$EXE" --toggle --data-dir "$DATA"; fi
}
lat() {  # lat show|hide label
  local r try
  for try in 1 2 3; do
    r=$(flip)
    log "lat $1 $2 try$try $r"
    case "$1:$r" in show:shown*|hide:hidden*) return ;; esac
    sleep 1
  done
}
CLIPBOARDX_PERF_TRACE="$OUT/trace.tsv" CLIPBOARDX_SINGLE_PROCESS=1 \
  open -n -g --env CLIPBOARDX_PERF_TRACE="$OUT/trace.tsv" --env CLIPBOARDX_SINGLE_PROCESS=1 \
  "$APP" --args --background --data-dir "$DATA"
sleep 10; sample boot+10s
for i in $(seq 1 50); do printf 'probe text %03d lorem ipsum' "$i" | pbcopy; sleep 0.2; done
sleep 5; sample after-populate
lat show calibrate; sleep 1; lat hide calibrate; sleep 1.5
for i in $(seq 1 "$CYCLES"); do lat show "cycle$i"; sleep 0.5; lat hide "cycle$i"; sleep 1.5; done
sample after-cycles
sleep 30; sample hidden+30s
sleep $(( IDLE > 30 ? IDLE - 30 : 0 )); sample "idle+${IDLE}s"
lat show "after-idle-${IDLE}s"; sleep 0.5; sample visible-after-idle
lat hide "after-idle-${IDLE}s"
sleep 30; sample final-hidden+30s
p=$(pid); [ -n "$p" ] && kill "$p"; sleep 3; p=$(pid); [ -n "$p" ] && kill -9 "$p"
rm -rf "$RUN"
log DONE
