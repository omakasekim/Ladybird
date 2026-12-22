// winwait: list or wait for on-screen windows owned by given PIDs (or an owner name).
// Usage:
//   winwait list                       -> print pid, owner, layer, bounds of on-screen windows
//   winwait wait <name|pid,...> [timeout_s] [minW] [minH]
//       polls CGWindowListCopyWindowInfo every 1 ms; prints wall-clock epoch seconds
//       (gettimeofday) when the first layer-0 window >= minW x minH appears for a match.
// Needs no Screen Recording permission (bounds, owner PID and name are public fields).
import CoreGraphics
import Foundation

func now() -> Double { var tv = timeval(); gettimeofday(&tv, nil); return Double(tv.tv_sec) + Double(tv.tv_usec) / 1e6 }

func windows() -> [[String: Any]] {
    let opts: CGWindowListOption = [.optionOnScreenOnly, .excludeDesktopElements]
    return (CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]]) ?? []
}

let args = CommandLine.arguments
if args.count >= 2 && args[1] == "list" {
    for w in windows() {
        let pid = w[kCGWindowOwnerPID as String] as? Int ?? -1
        let owner = w[kCGWindowOwnerName as String] as? String ?? "?"
        let layer = w[kCGWindowLayer as String] as? Int ?? -1
        let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
        print("\(pid)\t\(owner)\t\(layer)\t\(Int(b["Width"] ?? 0))x\(Int(b["Height"] ?? 0))\t\(w[kCGWindowNumber as String] ?? "")")
    }
    exit(0)
}
guard args.count >= 3, args[1] == "wait" else {
    FileHandle.standardError.write("usage: winwait list | winwait wait <owner-name|pid[,pid]> [timeout_s] [minW] [minH]\n".data(using: .utf8)!)
    exit(2)
}
let target = args[2]
let pids = Set(target.split(separator: ",").compactMap { Int($0) })
let timeout = args.count > 3 ? Double(args[3]) ?? 10 : 10
let minW = args.count > 4 ? Double(args[4]) ?? 100 : 100
let minH = args.count > 5 ? Double(args[5]) ?? 100 : 100
// Ignore windows that already exist when we start (e.g. the user's own Ghostty windows).
var preexisting = Set<Int>()
for w in windows() { if let n = w[kCGWindowNumber as String] as? Int { preexisting.insert(n) } }
let start = now()
while now() - start < timeout {
    for w in windows() {
        guard let n = w[kCGWindowNumber as String] as? Int, !preexisting.contains(n) else { continue }
        let pid = w[kCGWindowOwnerPID as String] as? Int ?? -1
        let owner = w[kCGWindowOwnerName as String] as? String ?? ""
        let layer = w[kCGWindowLayer as String] as? Int ?? -1
        let b = w[kCGWindowBounds as String] as? [String: Double] ?? [:]
        let ok = pids.isEmpty ? owner == target : pids.contains(pid)
        if ok && layer == 0 && (b["Width"] ?? 0) >= minW && (b["Height"] ?? 0) >= minH {
            print(String(format: "%.6f\t%d\t%@", now(), pid, owner))
            exit(0)
        }
    }
    usleep(1000)
}
print("timeout")
exit(1)
