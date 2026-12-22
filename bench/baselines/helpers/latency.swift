// latency: measure keystroke-to-photon latency of a terminal window using
// CGEvent.postToPid and ScreenCaptureKit.
//
// Usage:
//   latency <pid> <windowNumber> [samples=50] [--roi x,y,w,h]
//
// Notes:
//   - Requires Screen Recording and Accessibility (Post Event) permissions.
//   - --roi specifies a region of interest in window-local points (top-left origin).
//   - Default ROI is the entire window sampled every 4th pixel.
//   - Alternates between 'x' (ANSI keycode 7) and Backspace (keycode 51).
//   - Prints per-sample diagnostics and observed frame-interval granularity to stderr,
//     and one summary line to stdout:
//       latency_ms median=.. p90=.. min=.. max=.. n=.. missed=..

import CoreGraphics
import CoreMedia
import CoreVideo
import Darwin
import Foundation
import ScreenCaptureKit

private let kVKANSIX: CGKeyCode = 7
private let kVKDelete: CGKeyCode = 51
private let kStabilitySeconds: Double = 0.300
private let kSampleTimeoutSeconds: Double = 1.000
private let kInitialFrameTimeoutSeconds: Double = 3.000
private let kStabilityWaitTimeoutSeconds: Double = 5.000
private let kKeyHoldMicros: useconds_t = 2_000

struct LatencyError: Error {
    let message: String
    init(_ message: String) { self.message = message }
}

struct ROI {
    let x: Double
    let y: Double
    let width: Double
    let height: Double
}

struct Options {
    let pid: pid_t
    let windowNumber: CGWindowID
    let samples: Int
    let roi: ROI?
}

struct FrameRecord {
    let sequence: UInt64
    let displayTimeTicks: UInt64
    let displayTimeSeconds: Double
    let checksum: UInt64
}

final class MachClock: @unchecked Sendable {
    let numer: UInt64
    let denom: UInt64

    init() {
        var info = mach_timebase_info_data_t()
        if mach_timebase_info(&info) == KERN_SUCCESS && info.denom != 0 {
            numer = UInt64(info.numer)
            denom = UInt64(info.denom)
        } else {
            numer = 1
            denom = 1
        }
    }

    func nowTicks() -> UInt64 {
        mach_absolute_time()
    }

    func ticksToSeconds(_ ticks: UInt64) -> Double {
        (Double(ticks) * Double(numer) / Double(denom)) / 1_000_000_000.0
    }

    func deltaMs(from startTicks: UInt64, to endTicks: UInt64) -> Double {
        guard endTicks >= startTicks else { return -deltaMs(from: endTicks, to: startTicks) }
        let deltaTicks = endTicks - startTicks
        return (Double(deltaTicks) * Double(numer) / Double(denom)) / 1_000_000.0
    }
}

func stderrPrint(_ message: String) {
    if let data = (message + "\n").data(using: .utf8) {
        FileHandle.standardError.write(data)
    }
}

func usageAndExit(_ message: String? = nil) -> Never {
    if let message {
        stderrPrint("error: \(message)")
    }
    stderrPrint("usage: latency <pid> <windowNumber> [samples=50] [--roi x,y,w,h]")
    exit(2)
}

func parseROI(_ raw: String) -> ROI? {
    let parts = raw.split(separator: ",").map { $0.trimmingCharacters(in: .whitespaces) }
    guard parts.count == 4,
          let x = Double(parts[0]),
          let y = Double(parts[1]),
          let w = Double(parts[2]),
          let h = Double(parts[3]),
          x >= 0, y >= 0, w > 0, h > 0 else {
        return nil
    }
    return ROI(x: x, y: y, width: w, height: h)
}

func parseArgs() -> Options {
    let args = Array(CommandLine.arguments.dropFirst())
    var positionals: [String] = []
    var roi: ROI?
    var i = 0
    while i < args.count {
        let arg = args[i]
        if arg == "-h" || arg == "--help" {
            usageAndExit()
        } else if arg == "--roi" {
            guard i + 1 < args.count, let parsed = parseROI(args[i + 1]) else {
                usageAndExit("invalid --roi value; expected x,y,w,h (points, w>0, h>0)")
            }
            roi = parsed
            i += 2
        } else if arg.hasPrefix("--roi=") {
            let value = String(arg.dropFirst("--roi=".count))
            guard let parsed = parseROI(value) else {
                usageAndExit("invalid --roi value; expected x,y,w,h (points, w>0, h>0)")
            }
            roi = parsed
            i += 1
        } else if arg.hasPrefix("-") {
            usageAndExit("unknown option: \(arg)")
        } else {
            positionals.append(arg)
            i += 1
        }
    }

    guard positionals.count >= 2, positionals.count <= 3 else {
        usageAndExit("expected <pid> <windowNumber> [samples=50]")
    }
    guard let pid = pid_t(positionals[0]), pid > 0 else {
        usageAndExit("invalid pid: \(positionals[0])")
    }
    guard let windowNumber = CGWindowID(positionals[1]), windowNumber > 0 else {
        usageAndExit("invalid windowNumber: \(positionals[1])")
    }
    let samples: Int
    if positionals.count == 3 {
        guard let parsed = Int(positionals[2]), parsed > 0 else {
            usageAndExit("invalid samples count: \(positionals[2])")
        }
        samples = parsed
    } else {
        samples = 50
    }

    return Options(pid: pid, windowNumber: windowNumber, samples: samples, roi: roi)
}

func lookupWindowBounds(pid: pid_t, windowNumber: CGWindowID) -> Result<CGRect, LatencyError> {
    guard let infoList = CGWindowListCopyWindowInfo([.optionIncludingWindow], windowNumber) as? [[String: Any]],
          let win = infoList.first else {
        return .failure(LatencyError("window \(windowNumber) not found via CGWindowListCopyWindowInfo"))
    }
    guard let ownerPID = (win[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value else {
        return .failure(LatencyError("window \(windowNumber) is missing owner PID metadata"))
    }
    guard ownerPID == pid else {
        return .failure(LatencyError("window \(windowNumber) belongs to pid \(ownerPID), not requested pid \(pid)"))
    }
    guard let boundsDict = win[kCGWindowBounds as String] as? [String: Any],
          let bounds = CGRect(dictionaryRepresentation: boundsDict as CFDictionary),
          bounds.width > 0, bounds.height > 0 else {
        return .failure(LatencyError("window \(windowNumber) has invalid or empty bounds"))
    }
    return .success(bounds)
}

func displayMaxRefreshHz(for windowBounds: CGRect) -> Double {
    var displayID: CGDirectDisplayID = CGMainDisplayID()
    var count: UInt32 = 0
    if CGGetDisplaysWithRect(windowBounds, 1, &displayID, &count) != .success || count == 0 {
        displayID = CGMainDisplayID()
    }
    if let mode = CGDisplayCopyDisplayMode(displayID) {
        let hz = mode.refreshRate
        if hz >= 30.0 && hz <= 240.0 {
            return hz
        }
    }
    return 120.0
}

func computeChecksum(pixelBuffer: CVPixelBuffer, windowBounds: CGRect, roi: ROI?) -> UInt64? {
    guard CVPixelBufferLockBaseAddress(pixelBuffer, .readOnly) == kCVReturnSuccess else {
        return nil
    }
    defer {
        CVPixelBufferUnlockBaseAddress(pixelBuffer, .readOnly)
    }

    guard let baseAddress = CVPixelBufferGetBaseAddress(pixelBuffer) else {
        return nil
    }

    let width = CVPixelBufferGetWidth(pixelBuffer)
    let height = CVPixelBufferGetHeight(pixelBuffer)
    let bytesPerRow = CVPixelBufferGetBytesPerRow(pixelBuffer)
    guard width > 0, height > 0, bytesPerRow >= width * 4 else {
        return nil
    }

    let startX: Int
    let startY: Int
    let endX: Int
    let endY: Int
    let step: Int

    if let roi {
        let scaleX = Double(width) / Double(windowBounds.width)
        let scaleY = Double(height) / Double(windowBounds.height)
        startX = max(0, min(width, Int((roi.x * scaleX).rounded(.down))))
        startY = max(0, min(height, Int((roi.y * scaleY).rounded(.down))))
        endX = max(0, min(width, Int(((roi.x + roi.width) * scaleX).rounded(.up))))
        endY = max(0, min(height, Int(((roi.y + roi.height) * scaleY).rounded(.up))))
        guard endX > startX, endY > startY else {
            return nil
        }
        step = 1
    } else {
        startX = 0
        startY = 0
        endX = width
        endY = height
        step = 4
    }

    let baseBytes = baseAddress.assumingMemoryBound(to: UInt8.self)
    var hash: UInt64 = 0xcbf29ce484222325
    let fnvPrime: UInt64 = 0x100000001b3

    var y = startY
    while y < endY {
        let rowPtr = baseBytes.advanced(by: y * bytesPerRow)
        let rowPixels = UnsafeRawPointer(rowPtr).assumingMemoryBound(to: UInt32.self)
        var x = startX
        while x < endX {
            let bgr = UInt64(rowPixels[x] & 0x00FF_FFFF)
            hash ^= bgr
            hash = hash &* fnvPrime
            x += step
        }
        y += 1
    }

    return hash
}

func percentile(_ sorted: [Double], _ p: Double) -> Double {
    guard !sorted.isEmpty else { return .nan }
    if sorted.count == 1 { return sorted[0] }
    let pos = p * Double(sorted.count - 1)
    let lo = Int(pos.rounded(.down))
    let hi = Int(pos.rounded(.up))
    if lo == hi { return sorted[lo] }
    let frac = pos - Double(lo)
    return sorted[lo] + frac * (sorted[hi] - sorted[lo])
}

func formatMs(_ value: Double) -> String {
    value.isNaN ? "nan" : String(format: "%.2f", value)
}

final class StreamMonitor: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    private let clock: MachClock
    private let windowBounds: CGRect
    private let roi: ROI?
    private let condition = NSCondition()

    private var streamError: Error?
    private var frames: [FrameRecord] = []
    private var nextSequence: UInt64 = 1
    private var lastChecksum: UInt64?
    private var lastChangeTimeSeconds: Double = 0
    private var lastCompleteDisplayTicks: UInt64?
    private var allCompleteDeltasMs: [Double] = []
    private var statusCounts: [Int: Int] = [:]
    private var lastPixelSize: (Int, Int)?
    private var invalidROICount: Int = 0
    private var displayTimeFallbackCount: Int = 0

    init(clock: MachClock, windowBounds: CGRect, roi: ROI?) {
        self.clock = clock
        self.windowBounds = windowBounds
        self.roi = roi
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        condition.lock()
        streamError = error
        condition.broadcast()
        condition.unlock()
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen else { return }

        guard let attachmentsArray = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
              let attachments = attachmentsArray.first,
              let statusRaw = (attachments[.status] as? NSNumber)?.intValue else {
            return
        }

        condition.lock()
        statusCounts[statusRaw, default: 0] += 1
        condition.unlock()

        guard statusRaw == SCFrameStatus.complete.rawValue else {
            return
        }

        guard let pixelBuffer = CMSampleBufferGetImageBuffer(sampleBuffer) else {
            return
        }

        let width = CVPixelBufferGetWidth(pixelBuffer)
        let height = CVPixelBufferGetHeight(pixelBuffer)

        guard let checksum = computeChecksum(pixelBuffer: pixelBuffer, windowBounds: windowBounds, roi: roi) else {
            condition.lock()
            invalidROICount += 1
            condition.broadcast()
            condition.unlock()
            return
        }

        let nowTicks = clock.nowTicks()
        let displayTicks: UInt64
        var usedFallback = false
        if let rawDisplay = (attachments[.displayTime] as? NSNumber)?.uint64Value, rawDisplay > 0 {
            displayTicks = rawDisplay
        } else {
            displayTicks = nowTicks
            usedFallback = true
        }
        let displaySeconds = clock.ticksToSeconds(displayTicks)

        condition.lock()
        if usedFallback {
            displayTimeFallbackCount += 1
        }
        lastPixelSize = (width, height)

        if let prevTicks = lastCompleteDisplayTicks, displayTicks > prevTicks {
            allCompleteDeltasMs.append(clock.deltaMs(from: prevTicks, to: displayTicks))
        }
        lastCompleteDisplayTicks = displayTicks

        let arrivalSeconds = clock.ticksToSeconds(nowTicks)
        if lastChecksum == nil || lastChecksum != checksum {
            lastChecksum = checksum
            lastChangeTimeSeconds = arrivalSeconds
        }

        let record = FrameRecord(
            sequence: nextSequence,
            displayTimeTicks: displayTicks,
            displayTimeSeconds: displaySeconds,
            checksum: checksum
        )
        nextSequence += 1
        frames.append(record)
        if frames.count > 256 {
            frames.removeFirst(frames.count - 256)
        }
        condition.broadcast()
        condition.unlock()
    }

    func waitForFirstFrame(timeoutSeconds: Double) -> Result<Void, LatencyError> {
        let deadline = Date(timeIntervalSinceNow: timeoutSeconds)
        condition.lock()
        defer { condition.unlock() }

        while frames.isEmpty {
            if let streamError {
                return .failure(LatencyError("stream stopped with error: \(streamError.localizedDescription)"))
            }
            if invalidROICount > 0 {
                return .failure(LatencyError("ROI is empty or outside the captured frame bounds"))
            }
            if !condition.wait(until: deadline) {
                return .failure(LatencyError("timed out waiting for first complete frame from ScreenCaptureKit"))
            }
        }
        return .success(())
    }

    func waitForStableChecksum(stableSeconds: Double, timeoutSeconds: Double) -> Result<(checksum: UInt64, sequence: UInt64), LatencyError> {
        let overallDeadline = clock.ticksToSeconds(clock.nowTicks()) + timeoutSeconds
        condition.lock()
        defer { condition.unlock() }

        while true {
            if let streamError {
                return .failure(LatencyError("stream stopped with error: \(streamError.localizedDescription)"))
            }
            if invalidROICount > 0 {
                return .failure(LatencyError("ROI is empty or outside the captured frame bounds"))
            }
            let nowSec = clock.ticksToSeconds(clock.nowTicks())
            if nowSec >= overallDeadline {
                return .failure(LatencyError("timed out waiting for ROI checksum to stabilize for \(Int(stableSeconds * 1000)) ms"))
            }
            if let checksum = lastChecksum, let lastFrame = frames.last {
                let elapsed = nowSec - lastChangeTimeSeconds
                if elapsed >= stableSeconds {
                    return .success((checksum: checksum, sequence: lastFrame.sequence))
                }
                let remaining = min(stableSeconds - elapsed, overallDeadline - nowSec)
                _ = condition.wait(until: Date(timeIntervalSinceNow: max(0.001, remaining)))
            } else {
                let remaining = overallDeadline - nowSec
                _ = condition.wait(until: Date(timeIntervalSinceNow: max(0.001, remaining)))
            }
        }
    }

    func waitForChange(afterSendTicks sendTicks: UInt64, afterSequence minSeq: UInt64, baselineChecksum: UInt64, timeoutSeconds: Double) -> Result<FrameRecord?, LatencyError> {
        let deadlineSec = clock.ticksToSeconds(sendTicks) + timeoutSeconds
        var scanAfterSeq = minSeq

        condition.lock()
        defer { condition.unlock() }

        while true {
            if let streamError {
                return .failure(LatencyError("stream stopped with error: \(streamError.localizedDescription)"))
            }
            for frame in frames where frame.sequence > scanAfterSeq {
                scanAfterSeq = frame.sequence
                if frame.displayTimeTicks > sendTicks && frame.checksum != baselineChecksum {
                    return .success(frame)
                }
            }
            let nowSec = clock.ticksToSeconds(clock.nowTicks())
            let remaining = deadlineSec - nowSec
            if remaining <= 0 {
                return .success(nil)
            }
            _ = condition.wait(until: Date(timeIntervalSinceNow: remaining))
        }
    }

    func diagnosticsSummary() -> String {
        condition.lock()
        defer { condition.unlock() }

        let sortedAll = allCompleteDeltasMs.sorted()
        let burst = sortedAll.filter { $0 < 100.0 }
        let completeCount = statusCounts[SCFrameStatus.complete.rawValue, default: 0]
        let idleCount = statusCounts[SCFrameStatus.idle.rawValue, default: 0]
        let blankCount = statusCounts[SCFrameStatus.blank.rawValue, default: 0]
        let suspendedCount = statusCounts[SCFrameStatus.suspended.rawValue, default: 0]
        let otherCount = statusCounts.values.reduce(0, +) - completeCount - idleCount - blankCount - suspendedCount

        let pixelDesc: String
        if let (w, h) = lastPixelSize {
            pixelDesc = "\(w)x\(h)"
        } else {
            pixelDesc = "unknown"
        }

        var parts: [String] = []
        parts.append("stream_frames complete=\(completeCount) idle=\(idleCount) blank=\(blankCount) suspended=\(suspendedCount) other=\(otherCount) size=\(pixelDesc)")
        if !sortedAll.isEmpty {
            parts.append("frame_interval_ms median_all=\(formatMs(percentile(sortedAll, 0.5))) min=\(formatMs(sortedAll[0])) deltas=\(sortedAll.count)")
        } else {
            parts.append("frame_interval_ms median_all=nan deltas=0")
        }
        if !burst.isEmpty {
            parts.append("frame_interval_active_lt100ms median=\(formatMs(percentile(burst, 0.5))) min=\(formatMs(burst[0])) max=\(formatMs(burst[burst.count - 1])) deltas=\(burst.count)")
        }
        if displayTimeFallbackCount > 0 {
            parts.append("display_time_fallback_frames=\(displayTimeFallbackCount)")
        }
        return parts.joined(separator: "; ")
    }
}

func postKey(pid: pid_t, keyCode: CGKeyCode, source: CGEventSource) -> Bool {
    guard let down = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: true),
          let up = CGEvent(keyboardEventSource: source, virtualKey: keyCode, keyDown: false) else {
        return false
    }
    down.flags = []
    up.flags = []
    down.postToPid(pid)
    usleep(kKeyHoldMicros)
    up.postToPid(pid)
    return true
}

func run(options: Options) async -> Int32 {
    let hasScreenCapture = CGPreflightScreenCaptureAccess()
    let hasPostEvent = CGPreflightPostEventAccess()
    if !hasScreenCapture || !hasPostEvent {
        var missing: [String] = []
        if !hasScreenCapture { missing.append("Screen Recording (CGPreflightScreenCaptureAccess == false)") }
        if !hasPostEvent { missing.append("Accessibility / Post Event (CGPreflightPostEventAccess == false)") }
        stderrPrint("error: missing required macOS permission(s): \(missing.joined(separator: ", "))")
        return 1
    }

    let windowBounds: CGRect
    switch lookupWindowBounds(pid: options.pid, windowNumber: options.windowNumber) {
    case .success(let bounds):
        windowBounds = bounds
    case .failure(let err):
        stderrPrint("error: \(err.message)")
        return 1
    }

    guard let eventSource = CGEventSource(stateID: .privateState) else {
        stderrPrint("error: failed to create CGEventSource(.privateState)")
        return 1
    }

    let content: SCShareableContent
    do {
        content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false)
    } catch {
        stderrPrint("error: SCShareableContent failed: \(error.localizedDescription)")
        return 1
    }

    guard let scWindow = content.windows.first(where: { $0.windowID == options.windowNumber }) else {
        stderrPrint("error: SCShareableContent did not return windowID \(options.windowNumber)")
        return 1
    }
    if let appPID = scWindow.owningApplication?.processID, appPID != options.pid {
        stderrPrint("error: SCWindow \(options.windowNumber) belongs to pid \(appPID), not requested pid \(options.pid)")
        return 1
    }

    let filter = SCContentFilter(desktopIndependentWindow: scWindow)
    let scale = max(1.0, CGFloat(filter.pointPixelScale))
    let pixelWidth = max(1, Int((filter.contentRect.width * scale).rounded()))
    let pixelHeight = max(1, Int((filter.contentRect.height * scale).rounded()))

    let displayHz = displayMaxRefreshHz(for: windowBounds)
    let captureHz = max(120.0, displayHz)
    let timescale = CMTimeScale(max(1, Int32(captureHz.rounded())))

    let config = SCStreamConfiguration()
    config.width = pixelWidth
    config.height = pixelHeight
    config.minimumFrameInterval = CMTime(value: 1, timescale: timescale)
    config.queueDepth = 3
    config.pixelFormat = kCVPixelFormatType_32BGRA
    config.showsCursor = false
    config.capturesAudio = false

    let clock = MachClock()
    let monitor = StreamMonitor(clock: clock, windowBounds: windowBounds, roi: options.roi)
    let stream = SCStream(filter: filter, configuration: config, delegate: monitor)
    let sampleQueue = DispatchQueue(label: "latency.scstream.output", qos: .userInteractive)

    do {
        try stream.addStreamOutput(monitor, type: .screen, sampleHandlerQueue: sampleQueue)
        try await stream.startCapture()
    } catch {
        stderrPrint("error: failed to start SCStream: \(error.localizedDescription)")
        return 1
    }

    let stopStream: () async -> Void = {
        do {
            try await stream.stopCapture()
        } catch {
            stderrPrint("warning: stopCapture failed: \(error.localizedDescription)")
        }
    }

    let roiDesc: String
    if let roi = options.roi {
        roiDesc = String(format: "%.0f,%.0f,%.0f,%.0f pt (every pixel)", roi.x, roi.y, roi.width, roi.height)
    } else {
        roiDesc = "full window (every 4th pixel)"
    }
    stderrPrint(String(format: "config: pid=%d window=%u bounds=%.0fx%.0f pt capture=%dx%d px min_interval=%.2f ms (%d Hz; display=%.0f Hz) roi=[%@] samples=%d",
                       options.pid, options.windowNumber, windowBounds.width, windowBounds.height,
                       pixelWidth, pixelHeight, 1000.0 / Double(timescale), timescale, displayHz, roiDesc, options.samples))

    if case .failure(let err) = monitor.waitForFirstFrame(timeoutSeconds: kInitialFrameTimeoutSeconds) {
        stderrPrint("error: \(err.message)")
        await stopStream()
        return 1
    }

    var latenciesMs: [Double] = []
    var missed = 0

    for idx in 0..<options.samples {
        let stableState: (checksum: UInt64, sequence: UInt64)
        switch monitor.waitForStableChecksum(stableSeconds: kStabilitySeconds, timeoutSeconds: kStabilityWaitTimeoutSeconds) {
        case .success(let state):
            stableState = state
        case .failure(let err):
            stderrPrint("error: sample \(idx + 1)/\(options.samples): \(err.message)")
            await stopStream()
            return 1
        }

        let isBackspace = (idx % 2 == 1)
        let keyCode = isBackspace ? kVKDelete : kVKANSIX
        let keyName = isBackspace ? "bs" : "x"

        let tSend = clock.nowTicks()
        guard postKey(pid: options.pid, keyCode: keyCode, source: eventSource) else {
            stderrPrint("error: failed to create CGEvent for sample \(idx + 1)/\(options.samples)")
            await stopStream()
            return 1
        }

        switch monitor.waitForChange(
            afterSendTicks: tSend,
            afterSequence: stableState.sequence,
            baselineChecksum: stableState.checksum,
            timeoutSeconds: kSampleTimeoutSeconds
        ) {
        case .success(let maybeFrame):
            if let frame = maybeFrame {
                let latMs = clock.deltaMs(from: tSend, to: frame.displayTimeTicks)
                latenciesMs.append(latMs)
                stderrPrint(String(format: "sample %d/%d: key=%@ latency=%.2f ms", idx + 1, options.samples, keyName, latMs))
            } else {
                missed += 1
                stderrPrint("sample \(idx + 1)/\(options.samples): key=\(keyName) missed (>1000 ms)")
            }
        case .failure(let err):
            stderrPrint("error: sample \(idx + 1)/\(options.samples): \(err.message)")
            await stopStream()
            return 1
        }
    }

    await stopStream()
    stderrPrint(monitor.diagnosticsSummary())

    let sorted = latenciesMs.sorted()
    let median = percentile(sorted, 0.5)
    let p90 = percentile(sorted, 0.9)
    let minVal = sorted.first ?? .nan
    let maxVal = sorted.last ?? .nan

    print("latency_ms median=\(formatMs(median)) p90=\(formatMs(p90)) min=\(formatMs(minVal)) max=\(formatMs(maxVal)) n=\(sorted.count) missed=\(missed)")
    return sorted.isEmpty ? 1 : 0
}

final class ExitCodeBox: @unchecked Sendable {
    var code: Int32 = 1
}

let options = parseArgs()
let semaphore = DispatchSemaphore(value: 0)
let exitBox = ExitCodeBox()

Task {
    exitBox.code = await run(options: options)
    semaphore.signal()
}

semaphore.wait()
exit(exitBox.code)
