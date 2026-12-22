// keypost: post key events straight to one process (CGEvent.postToPid), so only the
// terminal under test receives them; nothing goes to the user's other windows.
// Usage: keypost <pid> <keycode> [cmd,shift,ctrl,alt] [--activate]
//   keycodes (ANSI): a=0 d=2 t=17 return=36 space=49
import AppKit
import CoreGraphics

let a = CommandLine.arguments
guard a.count >= 3, let pid = pid_t(a[1]), let key = CGKeyCode(a[2]) else {
    FileHandle.standardError.write("usage: keypost <pid> <keycode> [mods] [--activate]\n".data(using: .utf8)!)
    exit(2)
}
var flags: CGEventFlags = []
if a.count >= 4 && !a[3].hasPrefix("--") {
    for m in a[3].split(separator: ",") {
        switch m {
        case "cmd": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "ctrl": flags.insert(.maskControl)
        case "alt": flags.insert(.maskAlternate)
        default: break
        }
    }
}
if a.contains("--activate"), let app = NSRunningApplication(processIdentifier: pid) {
    app.activate()
    usleep(150_000)
}
let src = CGEventSource(stateID: .privateState)
guard let down = CGEvent(keyboardEventSource: src, virtualKey: key, keyDown: true),
      let up = CGEvent(keyboardEventSource: src, virtualKey: key, keyDown: false) else { exit(1) }
down.flags = flags
up.flags = flags
down.postToPid(pid)
usleep(5_000)
up.postToPid(pid)
