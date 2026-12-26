// Window-visibility and first-frame marker helper for the macOS summon probe.
//
//   probe perms                                      -> prints AX / event-post / screen-capture state
//   probe self-test                                  -> validates 4-state frame classifier and permission branch
//   probe flip <timeout_ms> <pid> key <marker_hex>         -> posts Ctrl+Opt+Shift+F9
//   probe flip <timeout_ms> <pid> cmd <marker_hex> ARGS... -> runs ARGS (e.g. `ClipboardX --toggle`)
//
// Outputs state, map time, verdict, valid frame time, and monotonic event timestamps.
// Uses ScreenCaptureKit (`SCScreenshotManager.captureImage`) on macOS 14+ instead of the
// obsoleted `CGWindowListCreateImage` API. When Screen Recording permission is not granted,
// it explicitly reports `metadata_only_unverified_first_frame` rather than fabricating a pass.
import ApplicationServices
import CoreGraphics
import Foundation
import ScreenCaptureKit

struct PanelInfo {
    let windowID: CGWindowID
    let bounds: CGRect
}

func findVisiblePanel(ownerPID: Int) -> PanelInfo? {
    guard let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] else {
        return nil
    }
    for w in list where (w[kCGWindowOwnerPID as String] as? Int) == ownerPID {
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

func classifyRGBAFrame(
    _ buf: [UInt8],
    expectedRGB: (Int, Int, Int),
    forbiddenRGB: (Int, Int, Int)? = nil
) -> String {
    guard buf.count >= 4 else { return "empty_image" }
    var buckets = Set<Int>()
    var expectedHits = 0
    var forbiddenHits = 0
    for i in stride(from: 0, to: buf.count - 3, by: 8) {
        let r = Int(buf[i])
        let g = Int(buf[i + 1])
        let b = Int(buf[i + 2])
        if buckets.count < 8 {
            buckets.insert(((r >> 4) << 8) | ((g >> 4) << 4) | (b >> 4))
        }
        if abs(r - expectedRGB.0) <= 24 && abs(g - expectedRGB.1) <= 24 && abs(b - expectedRGB.2) <= 24 {
            expectedHits += 1
        }
        if let f = forbiddenRGB,
           abs(r - f.0) <= 24 && abs(g - f.1) <= 24 && abs(b - f.2) <= 24 {
            forbiddenHits += 1
        }
    }
    if forbiddenHits >= 6 {
        return "stale_or_wrong_frame(forbidden_hits=\(forbiddenHits))"
    }
    if buckets.count < 4 {
        return "blank_or_skeleton_frame(buckets=\(buckets.count))"
    }
    if expectedHits < 6 {
        return "wrong_first_frame(hits=\(expectedHits))"
    }
    return "valid_marker(hits=\(expectedHits),buckets=\(buckets.count))"
}

func uptimeNS() -> UInt64 {
    DispatchTime.now().uptimeNanoseconds
}

struct CapturedFrame {
    let image: CGImage?
    let completedNS: UInt64
}

final class CaptureResult: @unchecked Sendable {
    private let lock = NSLock()
    private var result: CapturedFrame?
    private var expired = false

    func deliver(_ image: CGImage?) {
        let completedNS = uptimeNS()
        lock.lock()
        defer { lock.unlock() }
        if !expired {
            result = CapturedFrame(image: image, completedNS: completedNS)
        }
    }

    func finish(signaled: Bool, deadlineNS: UInt64) -> CapturedFrame? {
        lock.lock()
        defer { lock.unlock() }
        expired = true
        guard signaled, let result = result, result.completedNS <= deadlineNS else {
            return nil
        }
        return result
    }
}

func captureWindowViaScreenCaptureKit(_ info: PanelInfo, deadlineNS: UInt64) -> CapturedFrame? {
    guard #available(macOS 14.0, *) else {
        return nil
    }
    let sem = DispatchSemaphore(value: 0)
    let result = CaptureResult()
    let capture = Task {
        defer { sem.signal() }
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(
                false,
                onScreenWindowsOnly: true
            )
            guard let target = content.windows.first(where: { $0.windowID == info.windowID }) else {
                result.deliver(nil)
                return
            }
            let filter = SCContentFilter(desktopIndependentWindow: target)
            let config = SCStreamConfiguration()
            let scale = max(1, Int(filter.pointPixelScale.rounded()))
            config.width = max(1, Int(target.frame.width.rounded()) * scale)
            config.height = max(1, Int(target.frame.height.rounded()) * scale)
            config.scalesToFit = false
            config.showsCursor = false
            let image = try await SCScreenshotManager.captureImage(
                contentFilter: filter,
                configuration: config
            )
            result.deliver(image)
        } catch {
            result.deliver(nil)
        }
    }
    let signaled = sem.wait(timeout: DispatchTime(uptimeNanoseconds: deadlineNS)) == .success
    let frame = result.finish(signaled: signaled, deadlineNS: deadlineNS)
    if !signaled { capture.cancel() }
    return frame
}

func inspectWindowPixels(_ img: CGImage, expectedRGB: (Int, Int, Int)) -> String {
    let w = img.width
    let h = min(img.height, 720)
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
    return classifyRGBAFrame(buf, expectedRGB: expectedRGB, forbiddenRGB: (0xFF, 0x22, 0x00))
}

func runSelfTest() -> Int32 {
    let expected = (0xFF, 0x00, 0xAA)
    let forbidden = (0xFF, 0x22, 0x00)
    let w = 64
    let h = 64

    func makeFrame(base: (UInt8, UInt8, UInt8), rich: Bool, patch: (UInt8, UInt8, UInt8)?) -> [UInt8] {
        var buf = [UInt8](repeating: 0, count: w * h * 4)
        for y in 0..<h {
            for x in 0..<w {
                let idx = (y * w + x) * 4
                var r = base.0
                var g = base.1
                var b = base.2
                if rich {
                    let stripe = UInt8((y / 8) * 28)
                    r = stripe
                    g = UInt8(min(255, Int(stripe) + 16))
                    b = UInt8(min(255, Int(stripe) + 32))
                }
                if let p = patch, x >= 8 && x < 24 && y >= 8 && y < 24 {
                    r = p.0; g = p.1; b = p.2
                }
                buf[idx] = r; buf[idx + 1] = g; buf[idx + 2] = b; buf[idx + 3] = 255
            }
        }
        return buf
    }

    let blankRes = classifyRGBAFrame(makeFrame(base: (255, 255, 255), rich: false, patch: nil), expectedRGB: expected, forbiddenRGB: forbidden)
    let wrongRes = classifyRGBAFrame(makeFrame(base: (20, 20, 20), rich: true, patch: (0x00, 0xCC, 0x44)), expectedRGB: expected, forbiddenRGB: forbidden)
    let staleRes = classifyRGBAFrame(makeFrame(base: (20, 20, 20), rich: true, patch: (0xFF, 0x22, 0x00)), expectedRGB: expected, forbiddenRGB: forbidden)
    let validRes = classifyRGBAFrame(makeFrame(base: (20, 20, 20), rich: true, patch: (0xFF, 0x00, 0xAA)), expectedRGB: expected, forbiddenRGB: forbidden)
    let screenPerm = CGPreflightScreenCaptureAccess()
    let permBranch = screenPerm ? "screen_capture_granted" : "metadata_only_unverified_first_frame"

    print("CE_BLANK\t\(blankRes)")
    print("CE_WRONG_MARKER\t\(wrongRes)")
    print("CE_STALE_FORBIDDEN\t\(staleRes)")
    print("POS_VALID_MARKER\t\(validRes)")
    print("PERMISSION_BRANCH\t\(permBranch)")

    let ok = blankRes.hasPrefix("blank_or_skeleton_frame")
        && wrongRes.hasPrefix("wrong_first_frame")
        && staleRes.hasPrefix("stale_or_wrong_frame")
        && validRes.hasPrefix("valid_marker")
    print("SELF_TEST_VERDICT=\(ok ? "PASS" : "FAIL")")
    return ok ? 0 : 1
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
    let os = ProcessInfo.processInfo.operatingSystemVersionString
    print("ax_trusted=\(AXIsProcessTrusted()) post_events=\(CGPreflightPostEventAccess()) screen_capture=\(CGPreflightScreenCaptureAccess()) os=\"\(os)\" capture_api=ScreenCaptureKit")
    exit(0)
}
if args.count >= 2 && args[1] == "self-test" {
    exit(runSelfTest())
}
guard args.count >= 6, args[1] == "flip", let timeoutMs = Double(args[2]),
      timeoutMs > 0, timeoutMs <= 60000, let ownerPID = Int(args[3]), ownerPID > 0,
      let expectedRGB = parseHexRGB(args[5]),
      args[4] == "key" || (args[4] == "cmd" && args.count >= 7) else {
    print("usage: probe perms | probe self-test | probe flip <timeout_ms> <pid> key <marker_hex> | probe flip <timeout_ms> <pid> cmd <marker_hex> ARGS...")
    exit(2)
}

let initial = findVisiblePanel(ownerPID: ownerPID) != nil
let t0 = uptimeNS()
let deadlineNS = t0 + UInt64(timeoutMs * 1_000_000)
if args[4] == "key" {
    postToggleChord()
} else {
    let p = Process()
    p.executableURL = URL(fileURLWithPath: args[6])
    p.arguments = Array(args.dropFirst(7))
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    do { try p.run() } catch {
        print("spawn_error\ttimeout\tspawn_error\tna\t\(t0 / 1000)\tna\tna\tna\tna")
        exit(1)
    }
}

while uptimeNS() <= deadlineNS {
    let panel = findVisiblePanel(ownerPID: ownerPID)
    let mappedNS = uptimeNS()
    if (panel != nil) != initial && mappedNS <= deadlineNS {
        let mapMs = String(format: "%.3f", Double(mappedNS - t0) / 1_000_000)
        let timestamps = "\(t0 / 1000)\t\(mappedNS / 1000)"
        if let shownPanel = panel {
            guard CGPreflightScreenCaptureAccess() else {
                print("shown\t\(mapMs)\tmetadata_only_unverified_first_frame\tna\t\(timestamps)\tna\tna\tna")
                exit(1)
            }
            var firstVerdict: String?
            var captureStart = uptimeNS()
            var completedUS = "na"
            var classifiedUS = "na"
            var frameMs = "na"
            while captureStart <= deadlineNS {
                guard let frame = captureWindowViaScreenCaptureKit(shownPanel, deadlineNS: deadlineNS) else {
                    firstVerdict = firstVerdict ?? "capture_timeout_or_unavailable"
                    fputs("frame\tstart_us=\(captureStart / 1000)\tend_us=na\tverdict=capture_timeout_or_unavailable\n", stderr)
                    break
                }
                let verdict = frame.image.map { inspectWindowPixels($0, expectedRGB: expectedRGB) } ?? "capture_failed"
                firstVerdict = firstVerdict ?? verdict
                completedUS = String(frame.completedNS / 1000)
                classifiedUS = String(uptimeNS() / 1000)
                fputs("frame\tstart_us=\(captureStart / 1000)\tend_us=\(completedUS)\tclassified_us=\(classifiedUS)\tverdict=\(verdict)\n", stderr)
                if verdict.hasPrefix("valid_marker") {
                    frameMs = String(format: "%.3f", Double(frame.completedNS - t0) / 1_000_000)
                    break
                }
                if verdict == "capture_failed" { break }
                captureStart = uptimeNS()
            }
            let verdict = firstVerdict ?? "capture_timeout_or_unavailable"
            let valid = verdict.hasPrefix("valid_marker") && frameMs != "na"
            print("shown\t\(mapMs)\t\(verdict)\t\(frameMs)\t\(timestamps)\t\(captureStart / 1000)\t\(completedUS)\t\(classifiedUS)")
            exit(valid ? 0 : 1)
        } else {
            print("hidden\t\(mapMs)\tunmapped\tna\t\(timestamps)\tna\tna\tna")
            exit(0)
        }
    }
    usleep(500)
}
print("stayed-\(initial ? "visible" : "hidden")\ttimeout\tlost_toggle\tna\t\(t0 / 1000)\tna\tna\tna\tna")
exit(1)
