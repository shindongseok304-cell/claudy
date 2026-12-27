// Mac 조작 시험에서 입력을 받는 창. 받은 것을 줄마다 JSON 으로 적는다.
// 쓰임: receiver <기록 파일> <글 파일> <자리 파일>
import AppKit
let a = CommandLine.arguments
FileManager.default.createFile(atPath: a[1], contents: nil)
let log = FileHandle(forWritingAtPath: a[1])!
func put(_ d: [String: Any]) { log.write(try! JSONSerialization.data(withJSONObject: d, options: .sortedKeys)); log.write("\n".data(using: .utf8)!) }

let app = NSApplication.shared
app.setActivationPolicy(.regular)
let h = NSScreen.screens[0].frame.height
let w = NSWindow(contentRect: NSRect(x: 200, y: h - 700, width: 600, height: 500), styleMask: [.titled], backing: .buffered, defer: false)
w.title = "receiver"; w.level = .floating
let text = NSTextView(frame: NSRect(x: 0, y: 250, width: 600, height: 250))
text.isRichText = false; text.font = .systemFont(ofSize: 24)
text.isAutomaticTextReplacementEnabled = false; text.isAutomaticSpellingCorrectionEnabled = false
let pad = NSView(frame: NSRect(x: 0, y: 0, width: 600, height: 250))
w.contentView!.addSubview(text); w.contentView!.addSubview(pad)
w.makeKeyAndOrderFront(nil); app.activate(ignoringOtherApps: true)

NSEvent.addLocalMonitorForEvents(matching: .any) { e in
    let p = NSEvent.mouseLocation
    var d: [String: Any] = ["x": Int(p.x.rounded()), "y": Int((h - p.y).rounded()), "mods": Int(e.modifierFlags.intersection(.deviceIndependentFlagsMask).rawValue >> 16)]
    switch e.type {
    case .leftMouseDown, .rightMouseDown, .otherMouseDown: d["t"] = "down"; d["b"] = e.buttonNumber; d["n"] = e.clickCount
    case .leftMouseUp, .rightMouseUp, .otherMouseUp: d["t"] = "up"; d["b"] = e.buttonNumber; d["n"] = e.clickCount
    case .leftMouseDragged, .rightMouseDragged, .otherMouseDragged: d["t"] = "drag"; d["b"] = e.buttonNumber
    case .scrollWheel: d["t"] = "wheel"; d["dx"] = Double(e.scrollingDeltaX); d["dy"] = Double(e.scrollingDeltaY)
    case .keyDown: d["t"] = "key"; d["code"] = Int(e.keyCode); d["s"] = e.charactersIgnoringModifiers ?? ""
    case .keyUp: d["t"] = "keyup"; d["code"] = Int(e.keyCode)
    case .flagsChanged: d["t"] = "flags"; d["code"] = Int(e.keyCode)
    default: return e
    }
    put(d); return e
}
Timer.scheduledTimer(withTimeInterval: 0.2, repeats: true) { _ in
    try? text.string.write(toFile: a[2], atomically: true, encoding: .utf8)
    // 창이 실제로 놓인 곳(왼쪽 위가 0,0)
    let f = w.contentRect(forFrameRect: w.frame)
    try? "\(Int(f.minX)) \(Int(h - f.maxY)) \(app.isActive)".write(toFile: a[3], atomically: true, encoding: .utf8)
}
app.run()
