// Window-visibility and first-frame marker helper for the macOS summon probe.
//
//   probe perms                                      -> prints AX / event-post / screen-capture state
//   probe flip <timeout_ms> key <marker_hex>         -> posts Ctrl+Opt+Shift+F9
//   probe flip <timeout_ms> cmd <marker_hex> ARGS... -> runs ARGS (e.g. `ClipboardX --toggle`)
//
// Outputs `<shown|hidden|stayed-*>\t<ms|timeout>\t<marker_status>`.
// When Screen Recording permission is granted, `shown` captures the panel window pixels via
// `CGWindowListCreateImage` and validates both visual richness (non-blank) and `marker_hex`.
// Without Screen Recording permission, it explicitly reports `metadata_only_unverified_first_frame`
// instead of falsely claiming a verified first frame.
import ApplicationServices
import CoreGraphics
import Foundation

struct PanelInfo {
    let windowID: CGWindowID
    let bounds: CGRect
}

func findVisiblePanel() -> PanelInfo? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for w in list where (w[kCGWindowOwnerName as String] as? String) == "ClipboardX" {
        guard let b = w[kCGWindowBounds as String] as? [String: Any],
              let x = b["X"] as? Double, let y = b["Y"] as? Double,
              let width = b["Width"] as? Double, let height = b["Height"] as? Double,
              let wid = w[kCGWindowNumber as String] as? UInt32 else { continue }
        let alpha = (w[kCGWindowAlpha as String] as? Double) ?? 1
        if width > 200 && height > 100 && alpha > 0.01 {
            return PanelInfo(windowID: wid, bounds: CGRect(x: x, y: y, width: width, height: height))
        }
    }
    return nil
}

func parseHexRGB(_ hex: String) -> (Int, Int, Int)? {
    let s = hex.trimmingCharacters(in: CharacterSet(charactersIn: "# "))
    guard s.count == 6, let val = Int(s, radix: 16) else { return nil }
    return ((val >> 16) & 0xFF, (val >> 8) & 0xFF, val & 0xFF)
}

func inspectWindowPixels(_ info: PanelInfo, expectedRGB: (Int, Int, Int)) -> String {
    if !CGPreflightScreenCaptureAccess() {
        return "metadata_only_unverified_first_frame"
    }
    guard let img = CGWindowListCreateImage(
        .null,
        .optionIncludingWindow,
        info.windowID,
        [.boundsIgnoreFraming, .bestResolution]
    ) else {
        return "capture_failed"
    }
    let w = img.width
    let h = min(img.height, 480)
    guard w > 0, h > 0 else { return "empty_image" }
    var buf = [UInt8](repeating: 0, count: w * h * 4)
    guard let cs = CGColorSpace(name: CGColorSpace.sRGB),
          let ctx = CGContext(
              data: &buf,
              width: w,
              height: h,
              bitsPerComponent: 8,
              bytesPerRow: w * 4,
              space: cs,
              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
          ) else {
        return "context_failed"
    }
    ctx.draw(img, in: CGRect(x: 0, y: 0, width: w, height: h))
    var buckets = Set<Int>()
    var markerHits = 0
    for i in stride(from: 0, to: buf.count - 3, by: 8) {
        let r = Int(buf[i])
        let g = Int(buf[i + 1])
        let b = Int(buf[i + 2])
        if buckets.count < 8 {
            buckets.insert(((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4))
        }
        if abs(r - expectedRGB.0) <= 24 && abs(g - expectedRGB.1) <= 24 && abs(b - expectedRGB.2) <= 24 {
            markerHits += 1
        }
    }
    if buckets.count < 4 {
        return "blank_or_skeleton_frame(buckets=\(buckets.count))"
    }
    if markerHits < 6 {
        return "wrong_first_frame(hits=\(markerHits))"
    }
    return "valid_marker(hits=\(markerHits),buckets=\(buckets.count))"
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
guard args.count >= 5, args[1] == "flip", let timeoutMs = Double(args[2]),
      let expectedRGB = parseHexRGB(args[4]) else {
    print("usage: probe perms | probe flip <timeout_ms> key <marker_hex> | probe flip <timeout_ms> cmd <marker_hex> ARGS...")
    exit(2)
}

let initial = findVisiblePanel() != nil
let t0 = DispatchTime.now().uptimeNanoseconds
if args[3] == "key" {
    postToggleChord()
} else if args[3] == "cmd", args.count >= 6 {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: args[5])
    p.arguments = Array(args.dropFirst(6))
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch { print("spawn_error\ttimeout\tspawn_error"); exit(1) }
}

while true {
    let ms = Double(DispatchTime.now().uptimeNanoseconds - t0) / 1_000_000
    let panel = findVisiblePanel()
    let v = panel != nil
    if v != initial {
        if let shownPanel = panel {
            let status = inspectWindowPixels(shownPanel, expectedRGB: expectedRGB)
            print(String(format: "shown\t%.1f\t%@", ms, status))
        } else {
            print(String(format: "hidden\t%.1f\tbackground", ms))
        }
        exit(0)
    }
    if ms > timeoutMs {
        print("stayed-\(initial ? "visible" : "hidden")\ttimeout\tlost_toggle")
        exit(1)
    }
    usleep(500)
}
