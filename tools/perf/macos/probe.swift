// Window-visibility timing helper for the macOS summon probe.
//
//   probe perms                       -> prints AX / event-post / screen-capture permission state
//   probe flip <timeout_ms> key       -> posts Ctrl+Opt+Shift+F9 (needs Accessibility permission)
//   probe flip <timeout_ms> cmd ARGS  -> runs ARGS (e.g. `ClipboardX --toggle`)
//
// `flip` prints `<shown|hidden>\t<ms>` once the visibility of a large ClipboardX-owned on-screen
// window changes from its initial state, or `stayed-<state>\ttimeout`. Visibility comes from
// window-server metadata (no Screen Recording permission needed), so it marks the window being
// ordered on screen rather than its first painted pixels.
import ApplicationServices
import CoreGraphics
import Foundation

func visible() -> Bool {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else { return false }
    for w in list where (w[kCGWindowOwnerName as String] as? String) == "ClipboardX" {
        guard let b = w[kCGWindowBounds as String] as? [String: Any],
              let width = b["Width"] as? Double, let height = b["Height"] as? Double else { continue }
        let alpha = (w[kCGWindowAlpha as String] as? Double) ?? 1
        if width > 200 && height > 100 && alpha > 0.01 { return true }
    }
    return false
}

func postToggleChord() {
    let src = CGEventSource(stateID: .hidSystemState)
    let f9: CGKeyCode = 101
    let flags: CGEventFlags = [.maskControl, .maskAlternate, .maskShift]
    let down = CGEvent(keyboardEventSource: src, virtualKey: f9, keyDown: true)
    let up = CGEvent(keyboardEventSource: src, virtualKey: f9, keyDown: false)
    down?.flags = flags
    up?.flags = flags
    down?.post(tap: .cghidEventTap)
    up?.post(tap: .cghidEventTap)
}

let args = CommandLine.arguments
if args.count >= 2 && args[1] == "perms" {
    print("ax_trusted=\(AXIsProcessTrusted()) post_events=\(CGPreflightPostEventAccess()) screen_capture=\(CGPreflightScreenCaptureAccess())")
    exit(0)
}
guard args.count >= 4, args[1] == "flip", let timeoutMs = Double(args[2]) else {
    print("usage: probe perms | probe flip <timeout_ms> key | probe flip <timeout_ms> cmd ARGS...")
    exit(2)
}
let initial = visible()
let t0 = DispatchTime.now().uptimeNanoseconds
if args[3] == "key" {
    postToggleChord()
} else if args[3] == "cmd", args.count >= 5 {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: args[4])
    p.arguments = Array(args.dropFirst(5))
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch { print("spawn_error"); exit(1) }
}
while true {
    let ms = Double(DispatchTime.now().uptimeNanoseconds - t0) / 1_000_000
    let v = visible()
    if v != initial { print(String(format: "%@\t%.1f", v ? "shown" : "hidden", ms)); exit(0) }
    if ms > timeoutMs { print("stayed-\(initial ? "visible" : "hidden")\ttimeout"); exit(1) }
    usleep(500)
}
