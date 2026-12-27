// axbg  앱을 앞으로 꺼내지 않고 접근성 API 로 조작하는 도구 (Claudy 용)
// 원칙  activate 를 부르지 않는다. 실제 커서를 옮기지 않는다. 매 동작 전후의 맨 앞 앱과 커서 위치를 결과에 적는다.
import Cocoa
import ApplicationServices

let VERSION = "0.1.0"

func nfc(_ s: String) -> String { s.precomposedStringWithCanonicalMapping }

func jsonOut(_ d: Any) {
    let j = try! JSONSerialization.data(withJSONObject: d, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])
    print(String(data: j, encoding: .utf8)!)
}

struct Fail: Error { let msg: String }

func findApp(_ id: String) throws -> NSRunningApplication {
    // 같은 앱이 둘 떠 있으면 pid 로 가른다
    if let p = Int32(id) {
        if let a = NSRunningApplication(processIdentifier: p) { return a }
        throw Fail(msg: "앱이 실행 중이 아님 pid \(p)")
    }
    for _ in 0..<5 {
        if let a = NSRunningApplication.runningApplications(withBundleIdentifier: id).first { return a }
        usleep(200_000)
    }
    if let a = NSWorkspace.shared.runningApplications.first(where: { nfc($0.localizedName ?? "") == nfc(id) }) { return a }
    throw Fail(msg: "앱이 실행 중이 아님 \(id)")
}

func attrAny(_ e: AXUIElement, _ n: String) -> AnyObject? {
    var v: CFTypeRef?
    guard AXUIElementCopyAttributeValue(e, n as CFString, &v) == .success else { return nil }
    return v
}
func attrS(_ e: AXUIElement, _ n: String) -> String {
    guard let v = attrAny(e, n) else { return "" }
    if let s = v as? String { return s }
    if let n = v as? NSNumber { return n.stringValue }
    return ""
}
func attrB(_ e: AXUIElement, _ n: String) -> Bool? { (attrAny(e, n) as? NSNumber)?.boolValue }
func kids(_ e: AXUIElement) -> [AXUIElement] { (attrAny(e, kAXChildrenAttribute as String) as? [AXUIElement]) ?? [] }
func actions(_ e: AXUIElement) -> [String] {
    var a: CFArray?
    guard AXUIElementCopyActionNames(e, &a) == .success, let arr = a as? [String] else { return [] }
    return arr
}
func frameOf(_ e: AXUIElement) -> [Double]? {
    guard let p = attrAny(e, kAXPositionAttribute as String), let s = attrAny(e, kAXSizeAttribute as String) else { return nil }
    var pt = CGPoint.zero, sz = CGSize.zero
    AXValueGetValue(p as! AXValue, .cgPoint, &pt)
    AXValueGetValue(s as! AXValue, .cgSize, &sz)
    return [Double(pt.x), Double(pt.y), Double(sz.width), Double(sz.height)]
}

func snapshot() -> [String: Any] {
    // NSWorkspace 값은 실행 루프 없이는 갱신되지 않으므로 접근성 API 로 지금 맨 앞 앱을 읽는다
    var f = NSWorkspace.shared.frontmostApplication
    var fa: CFTypeRef?
    if AXUIElementCopyAttributeValue(AXUIElementCreateSystemWide(), kAXFocusedApplicationAttribute as CFString, &fa) == .success {
        var pid: pid_t = 0
        AXUIElementGetPid(fa as! AXUIElement, &pid)
        if let a = NSRunningApplication(processIdentifier: pid) { f = a }
    } else if let a = NSWorkspace.shared.runningApplications.first(where: { NSRunningApplication(processIdentifier: $0.processIdentifier)?.isActive ?? false }) { f = a }
    let c = CGEvent(source: nil)?.location ?? .zero
    return ["front": f?.bundleIdentifier ?? "", "front_name": f?.localizedName ?? "", "cursor": [Int(c.x), Int(c.y)]]
}

func describe(_ e: AXUIElement) -> [String: Any] {
    var d: [String: Any] = ["role": attrS(e, kAXRoleAttribute as String)]
    let sub = attrS(e, kAXSubroleAttribute as String); if !sub.isEmpty { d["subrole"] = sub }
    let t = attrS(e, kAXTitleAttribute as String); if !t.isEmpty { d["title"] = nfc(t) }
    let desc = attrS(e, kAXDescriptionAttribute as String); if !desc.isEmpty { d["desc"] = nfc(desc) }
    let v = attrS(e, kAXValueAttribute as String); if !v.isEmpty { d["value"] = nfc(String(v.prefix(200))) }
    let idf = attrS(e, kAXIdentifierAttribute as String); if !idf.isEmpty { d["id"] = idf }
    if let en = attrB(e, kAXEnabledAttribute as String), !en { d["enabled"] = false }
    if let sel = attrB(e, kAXSelectedAttribute as String), sel { d["selected"] = true }
    return d
}

// ---- 메뉴 ----
func menuBarItems(_ appEl: AXUIElement) throws -> [AXUIElement] {
    guard let mb = attrAny(appEl, kAXMenuBarAttribute as String) else { throw Fail(msg: "메뉴 막대를 읽지 못함 (손쉬운 사용 권한 확인)") }
    return kids(mb as! AXUIElement)
}
func matchTitle(_ have: String, _ want: String) -> Bool {
    let h = nfc(have), w = nfc(want)
    if h == w { return true }
    // 말줄임표 차이와 * 와일드카드 허용
    if h.replacingOccurrences(of: "…", with: "...") == w.replacingOccurrences(of: "…", with: "...") { return true }
    if w.contains("*") {
        let parts = w.components(separatedBy: "*").filter { !$0.isEmpty }
        var idx = h.startIndex
        for p in parts { guard let r = h.range(of: p, range: idx..<h.endIndex) else { return false }; idx = r.upperBound }
        return true
    }
    return false
}
func menuFind(_ appEl: AXUIElement, _ path: [String]) throws -> AXUIElement {
    guard !path.isEmpty else { throw Fail(msg: "메뉴 경로가 비어 있음") }
    var level = try menuBarItems(appEl)
    var cur: AXUIElement? = nil
    for (i, name) in path.enumerated() {
        guard let hit = level.first(where: { matchTitle(attrS($0, kAXTitleAttribute as String), name) }) else {
            let have = level.map { nfc(attrS($0, kAXTitleAttribute as String)) }.filter { !$0.isEmpty }
            throw Fail(msg: "메뉴 항목 없음 「\(name)」 (\(i + 1)번째). 있는 항목 \(have)")
        }
        cur = hit
        if i < path.count - 1 {
            guard let sub = kids(hit).first else { throw Fail(msg: "「\(name)」 아래에 하위 메뉴 없음") }
            level = kids(sub)
        }
    }
    return cur!
}
func menuItemInfo(_ e: AXUIElement) -> [String: Any] {
    var d: [String: Any] = ["title": nfc(attrS(e, kAXTitleAttribute as String)), "enabled": attrB(e, kAXEnabledAttribute as String) ?? false]
    let ch = attrS(e, kAXMenuItemCmdCharAttribute as String)
    if !ch.isEmpty {
        let m = (attrAny(e, kAXMenuItemCmdModifiersAttribute as String) as? NSNumber)?.intValue ?? 0
        var k = ""
        if m & 4 != 0 { k += "ctrl+" }; if m & 2 != 0 { k += "opt+" }; if m & 1 != 0 { k += "shift+" }; if m & 8 == 0 { k += "cmd+" }
        d["key"] = k + ch.lowercased()
    }
    let mark = attrS(e, kAXMenuItemMarkCharAttribute as String); if !mark.isEmpty { d["mark"] = mark }
    if let sub = kids(e).first, !kids(sub).isEmpty { d["submenu"] = true }
    return d
}

// ---- 요소 트리 ----
// 경로  w0/3/1  = 0번 창의 3번째 자식의 1번째 자식.  app/..  = 앱 요소 기준
// 찾기 경로  <기준>//role=AXOutline,desc=사이드바/3
//   기준 아래를 훑어 조건에 맞는 첫 요소를 고른 뒤 나머지 경로를 잇는다. desc, title, value, id 는 부분 일치
func findFirst(_ e: AXUIElement, _ conds: [(String, String)], _ depth: Int) -> AXUIElement? {
    let d = describe(e)
    var hit = true
    for (k, v) in conds {
        let have = (d[k] as? String) ?? ""
        if k == "role" || k == "subrole" { if have != v { hit = false; break } }
        else if !have.contains(v) { hit = false; break }
    }
    if hit { return e }
    if depth >= 18 { return nil }
    for k in kids(e) { if let r = findFirst(k, conds, depth + 1) { return r } }
    return nil
}
func resolve(_ appEl: AXUIElement, _ fullPath: String) throws -> AXUIElement {
    if let r = fullPath.range(of: "//") {
        let base = try resolveIdx(appEl, String(fullPath[..<r.lowerBound]))
        let rest = String(fullPath[r.upperBound...])
        let q = rest.split(separator: "/", maxSplits: 1).map(String.init)
        let conds = q[0].split(separator: ",").compactMap { kv -> (String, String)? in
            let p = kv.split(separator: "=", maxSplits: 1).map(String.init)
            return p.count == 2 ? (p[0], nfc(p[1])) : nil
        }
        guard !conds.isEmpty, let hit = findFirst(base, conds, 0) else { throw Fail(msg: "조건에 맞는 요소 없음 \(q[0])") }
        var cur = hit
        if q.count > 1 {
            for p in q[1].split(separator: "/") {
                guard let n = Int(p) else { throw Fail(msg: "경로 조각이 숫자가 아님 \(p)") }
                let k = kids(cur)
                guard n < k.count else { throw Fail(msg: "자식 \(n) 없음 (자식 \(k.count)개) 경로 \(fullPath)") }
                cur = k[n]
            }
        }
        return cur
    }
    return try resolveIdx(appEl, fullPath)
}
func resolveIdx(_ appEl: AXUIElement, _ path: String) throws -> AXUIElement {
    var parts = path.split(separator: "/").map(String.init)
    guard !parts.isEmpty else { throw Fail(msg: "경로가 비어 있음") }
    var cur: AXUIElement
    let head = parts.removeFirst()
    if head == "app" { cur = appEl }
    else if head.hasPrefix("w"), let n = Int(head.dropFirst()) {
        let ws = (attrAny(appEl, kAXWindowsAttribute as String) as? [AXUIElement]) ?? []
        guard n < ws.count else { throw Fail(msg: "창 \(n) 없음 (창 \(ws.count)개)") }
        cur = ws[n]
    } else if head.hasPrefix("w:") {
        // w:<창 제목>  창 순서는 앱이 앞에 있는지에 따라 바뀌므로 제목으로 찾는 쪽이 안전하다
        let ws = (attrAny(appEl, kAXWindowsAttribute as String) as? [AXUIElement]) ?? []
        let t = nfc(String(head.dropFirst(2)))
        guard let w = ws.first(where: { nfc(attrS($0, kAXTitleAttribute as String)) == t }) else {
            throw Fail(msg: "제목이 「\(t)」 인 창 없음. 있는 창 \(ws.map { nfc(attrS($0, kAXTitleAttribute as String)) })")
        }
        cur = w
    } else { throw Fail(msg: "경로는 w<번호>, w:<창 제목>, app 중 하나로 시작") }
    for p in parts {
        guard let n = Int(p) else { throw Fail(msg: "경로 조각이 숫자가 아님 \(p)") }
        let k = kids(cur)
        guard n < k.count else { throw Fail(msg: "자식 \(n) 없음 (자식 \(k.count)개) 경로 \(path)") }
        cur = k[n]
    }
    return cur
}
func walk(_ e: AXUIElement, _ path: String, _ depth: Int, _ maxDepth: Int, _ filt: (([String: Any]) -> Bool)?, _ acc: inout [[String: Any]], _ limit: Int) {
    if acc.count >= limit { return }
    var d = describe(e); d["path"] = path
    if filt == nil || filt!(d) { acc.append(d) }
    if depth >= maxDepth { return }
    for (i, k) in kids(e).enumerated() { walk(k, "\(path)/\(i)", depth + 1, maxDepth, filt, &acc, limit) }
}

// ---- 키 ----
let KEYS: [String: CGKeyCode] = [
    "a": 0, "s": 1, "d": 2, "f": 3, "h": 4, "g": 5, "z": 6, "x": 7, "c": 8, "v": 9, "b": 11, "q": 12, "w": 13, "e": 14, "r": 15, "y": 16, "t": 17,
    "1": 18, "2": 19, "3": 20, "4": 21, "6": 22, "5": 23, "=": 24, "9": 25, "7": 26, "-": 27, "8": 28, "0": 29, "]": 30, "o": 31, "u": 32, "[": 33,
    "i": 34, "p": 35, "l": 37, "j": 38, "'": 39, "k": 40, ";": 41, "\\": 42, ",": 43, "/": 44, "n": 45, "m": 46, ".": 47, "`": 50,
    "return": 36, "enter": 36, "tab": 48, "space": 49, "delete": 51, "backspace": 51, "esc": 53, "escape": 53, "fdelete": 117,
    "home": 115, "end": 119, "pageup": 116, "pagedown": 121, "left": 123, "right": 124, "down": 125, "up": 126,
    "f1": 122, "f2": 120, "f3": 99, "f4": 118, "f5": 96, "f6": 97, "f7": 98, "f8": 100, "f9": 101, "f10": 109, "f11": 103, "f12": 111,
]
func postKey(_ pid: pid_t, _ spec: String) throws {
    var flags: CGEventFlags = []
    var key: CGKeyCode? = nil
    for p in spec.lowercased().split(separator: "+").map(String.init) {
        switch p {
        case "cmd", "command": flags.insert(.maskCommand)
        case "shift": flags.insert(.maskShift)
        case "opt", "option", "alt": flags.insert(.maskAlternate)
        case "ctrl", "control": flags.insert(.maskControl)
        default:
            guard let k = KEYS[p] else { throw Fail(msg: "모르는 키 \(p)") }
            key = k
        }
    }
    guard let k = key else { throw Fail(msg: "키가 없음 \(spec)") }
    let src = CGEventSource(stateID: .privateState)
    for down in [true, false] {
        guard let ev = CGEvent(keyboardEventSource: src, virtualKey: k, keyDown: down) else { throw Fail(msg: "키 이벤트 생성 실패") }
        // 실제 키보드가 내는 값과 같게 방향키와 기능 키에는 보조 표시를 붙인다
        var fl = flags
        if (123...126).contains(Int(k)) { fl.insert(.maskNumericPad); fl.insert(.maskSecondaryFn) }
        if [115, 119, 116, 121, 117].contains(Int(k)) || (96...122).contains(Int(k)) && ![115, 119, 116, 121, 117].contains(Int(k)) && KEYS.first(where: { $0.value == k })?.key.hasPrefix("f") == true { fl.insert(.maskSecondaryFn) }
        ev.flags = fl
        ev.postToPid(pid)
        usleep(20_000)
    }
}
func postText(_ pid: pid_t, _ text: String) {
    let src = CGEventSource(stateID: .privateState)
    for ch in text {
        let u = Array(String(ch).utf16)
        for down in [true, false] {
            if let ev = CGEvent(keyboardEventSource: src, virtualKey: 0, keyDown: down) {
                ev.keyboardSetUnicodeString(stringLength: u.count, unicodeString: u)
                ev.postToPid(pid)
            }
            usleep(8_000)
        }
    }
}
func postClick(_ pid: pid_t, _ x: Double, _ y: Double, _ count: Int) {
    let src = CGEventSource(stateID: .privateState)
    let pt = CGPoint(x: x, y: y)
    for i in 1...max(1, count) {
        for t in [CGEventType.leftMouseDown, CGEventType.leftMouseUp] {
            if let ev = CGEvent(mouseEventSource: src, mouseType: t, mouseCursorPosition: pt, mouseButton: .left) {
                ev.setIntegerValueField(.mouseEventClickState, value: Int64(i))
                ev.postToPid(pid)
            }
            usleep(30_000)
        }
    }
}

// ---- 한 동작 실행 ----
func runOp(_ op: [String: Any]) throws -> [String: Any] {
    let name = (op["op"] as? String) ?? ""
    if name == "front" { return snapshot() }
    if name == "trusted" { return ["trusted": AXIsProcessTrusted(), "version": VERSION] }
    if name == "access" { return ["input": AXIsProcessTrusted(), "screen": CGPreflightScreenCaptureAccess(), "version": VERSION] }
    if name == "sleep" { usleep(UInt32(((op["sec"] as? Double) ?? 1.0) * 1_000_000)); return [:] }
    guard let appId = op["app"] as? String else { throw Fail(msg: "app 이 없음") }
    let app = try findApp(appId)
    let appEl = AXUIElementCreateApplication(app.processIdentifier)
    AXUIElementSetMessagingTimeout(appEl, Float((op["timeout"] as? Double) ?? 15))
    switch name {
    case "windows":
        let ws = (attrAny(appEl, kAXWindowsAttribute as String) as? [AXUIElement]) ?? []
        return ["pid": Int(app.processIdentifier), "active": app.isActive, "hidden": app.isHidden,
                "windows": ws.enumerated().map { (i, w) -> [String: Any] in
                    var d = describe(w); d["path"] = "w\(i)"; if let f = frameOf(w) { d["frame"] = f }
                    if let m = attrB(w, kAXMainAttribute as String) { d["main"] = m }
                    if let m = attrB(w, kAXMinimizedAttribute as String), m { d["minimized"] = true }
                    return d }]
    case "menu_list":
        let path = (op["path"] as? [String]) ?? []
        if path.isEmpty { return ["items": try menuBarItems(appEl).map { nfc(attrS($0, kAXTitleAttribute as String)) }] }
        let e = try menuFind(appEl, path)
        guard let sub = kids(e).first else { return ["item": menuItemInfo(e)] }
        return ["items": kids(sub).map(menuItemInfo).filter { !(($0["title"] as? String) ?? "").isEmpty }]
    case "menu_press":
        let path = (op["path"] as? [String]) ?? []
        let e = try menuFind(appEl, path)
        let info = menuItemInfo(e)
        if !((info["enabled"] as? Bool) ?? false) { throw Fail(msg: "메뉴 항목이 비활성 \(path). 누르지 않음") }
        if let expect = op["expect_title"] as? String, !matchTitle((info["title"] as? String) ?? "", expect) {
            throw Fail(msg: "메뉴 이름이 기대와 다름. 실제 「\(info["title"] ?? "")」 기대 「\(expect)」. 누르지 않음")
        }
        let r = AXUIElementPerformAction(e, kAXPressAction as CFString)
        if r != .success && r != .cannotComplete { throw Fail(msg: "AXPress 실패 코드 \(r.rawValue)") }
        return ["pressed": info, "ax_result": Int(r.rawValue)]
    case "tree":
        let root = try resolve(appEl, (op["path"] as? String) ?? "w0")
        let role = op["role"] as? String, match = (op["match"] as? String).map(nfc)
        let filt: (([String: Any]) -> Bool)? = (role == nil && match == nil) ? nil : { d in
            if let r = role, (d["role"] as? String) != r { return false }
            if let m = match {
                let hay = [d["title"], d["desc"], d["value"], d["id"]].compactMap { $0 as? String }.joined(separator: "|")
                if !hay.contains(m) { return false }
            }
            return true
        }
        var acc: [[String: Any]] = []
        walk(root, (op["path"] as? String) ?? "w0", 0, (op["depth"] as? Int) ?? 4, filt, &acc, (op["limit"] as? Int) ?? 300)
        return ["count": acc.count, "elements": acc]
    case "get":
        let e = try resolve(appEl, (op["path"] as? String) ?? "")
        var d = describe(e); d["actions"] = actions(e); if let f = frameOf(e) { d["frame"] = f }
        var names: CFArray?
        if AXUIElementCopyAttributeNames(e, &names) == .success { d["attributes"] = names as? [String] ?? [] }
        d["children"] = kids(e).count
        return d
    case "act":
        let e = try resolve(appEl, (op["path"] as? String) ?? "")
        let a = (op["action"] as? String) ?? (kAXPressAction as String)
        guard actions(e).contains(a) else { throw Fail(msg: "이 요소에 없는 동작 \(a). 있는 동작 \(actions(e))") }
        let r = AXUIElementPerformAction(e, a as CFString)
        if r != .success && r != .cannotComplete { throw Fail(msg: "동작 실패 코드 \(r.rawValue)") }
        return ["acted": describe(e), "action": a, "ax_result": Int(r.rawValue)]
    case "set":
        let e = try resolve(appEl, (op["path"] as? String) ?? "")
        let a = (op["attr"] as? String) ?? (kAXValueAttribute as String)
        guard let v = op["value"] else { throw Fail(msg: "value 가 없음") }
        var settable: DarwinBoolean = false
        AXUIElementIsAttributeSettable(e, a as CFString, &settable)
        guard settable.boolValue else { throw Fail(msg: "바꿀 수 없는 속성 \(a)") }
        let r = AXUIElementSetAttributeValue(e, a as CFString, v as CFTypeRef)
        if r != .success { throw Fail(msg: "속성 설정 실패 코드 \(r.rawValue)") }
        return ["set": a, "now": describe(e)]
    case "key":
        // 프로세스 지정 키 입력. 앱이 뒤에 있어도 그 앱에만 간다
        let keys = (op["keys"] as? [String]) ?? ((op["keys"] as? String).map { [$0] } ?? [])
        for k in keys { try postKey(app.processIdentifier, k); usleep(UInt32(((op["gap"] as? Double) ?? 0.15) * 1_000_000)) }
        return ["sent": keys]
    case "type":
        postText(app.processIdentifier, (op["text"] as? String) ?? "")
        return ["typed": ((op["text"] as? String) ?? "").count]
    case "click":
        // 프로세스 지정 마우스 입력. 실제 커서는 움직이지 않는다. 앱에 따라 무시될 수 있음
        guard let x = op["x"] as? Double ?? (op["x"] as? Int).map(Double.init), let y = op["y"] as? Double ?? (op["y"] as? Int).map(Double.init) else { throw Fail(msg: "x, y 가 없음") }
        postClick(app.processIdentifier, x, y, (op["count"] as? Int) ?? 1)
        return ["clicked": [x, y]]
    case "ax_frontmost":
        // 시험용. 지정한 앱을 맨 앞으로 꺼낸다. 평소 조작에는 쓰지 않는다
        let r = AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        return ["ax_result": Int(r.rawValue)]
    case "row":
        // 목록(AXOutline, AXTable)에서 이름으로 행을 찾아 고르거나 누른다
        let olPath = (op["outline"] as? String) ?? ""
        let ol = try resolve(appEl, olPath)
        let want = nfc((op["name"] as? String) ?? "")
        let suffix = (op["suffix"] as? Bool) ?? false
        var names: [String] = []
        for (i, r) in kids(ol).enumerated() where attrS(r, kAXRoleAttribute as String) == "AXRow" {
            var acc: [[String: Any]] = []
            walk(r, "", 0, 4, nil, &acc, 40)
            let nm = acc.compactMap { ($0["value"] as? String) ?? ($0["title"] as? String) }.first ?? ""
            names.append(nm)
            if nm == want || (suffix && nm.hasSuffix(want)) {
                let what = (op["do"] as? String) ?? "get"
                var res: [String: Any] = ["row": i, "name": nm, "path": "\(olPath)/\(i)"]
                if what == "select" {
                    let r1 = AXUIElementSetAttributeValue(r, kAXSelectedAttribute as CFString, kCFBooleanTrue)
                    let r2 = AXUIElementSetAttributeValue(ol, kAXSelectedRowsAttribute as CFString, [r] as CFArray)
                    res["ax_result"] = [Int(r1.rawValue), Int(r2.rawValue)]
                } else if what == "press" {
                    guard let c = kids(r).first(where: { actions($0).contains(kAXPressAction as String) }) else { throw Fail(msg: "행에 누를 수 있는 칸이 없음") }
                    res["ax_result"] = Int(AXUIElementPerformAction(c, kAXPressAction as CFString).rawValue)
                }
                usleep(300_000)
                res["selected"] = attrB(r, kAXSelectedAttribute as String) ?? false
                return res
            }
        }
        throw Fail(msg: "행 없음 「\(want)」. 있는 행 \(names)")
    default:
        throw Fail(msg: "모르는 동작 \(name)")
    }
}

// ---- 진입 ----
// 사용  axbg '<JSON 동작 하나 또는 배열>'   또는  axbg -  (표준입력)
// 배열이면 순서대로 실행하고 하나라도 실패하면 거기서 멈춘다
var raw = CommandLine.arguments.dropFirst().first ?? "-"
if raw == "-" { raw = String(data: FileHandle.standardInput.readDataToEndOfFile(), encoding: .utf8) ?? "" }
if raw == "--version" { print(VERSION); exit(0) }
guard let data = raw.data(using: .utf8), let parsed = try? JSONSerialization.jsonObject(with: data) else {
    jsonOut(["ok": false, "error": "JSON 해석 실패"]); exit(2)
}
// 입력 형태
//   배열 또는 동작 하나            앞으로 꺼내지 않고 실행 (기본)
//   {"lease": {...}, "ops": [...]}  앞에 있어야만 되는 동작용. 사용자가 손을 뗀 틈에만 잠깐 앞으로 꺼냈다가 원래 앱으로 되돌린다
func hidIdle() -> Double { CGEventSource.secondsSinceLastEventType(.hidSystemState, eventType: CGEventType(rawValue: ~0)!) }
func frontPid() -> pid_t {
    var fa: CFTypeRef?
    guard AXUIElementCopyAttributeValue(AXUIElementCreateSystemWide(), kAXFocusedApplicationAttribute as CFString, &fa) == .success else { return 0 }
    var pid: pid_t = 0
    AXUIElementGetPid(fa as! AXUIElement, &pid)
    return pid
}
func isFront(_ pid: pid_t) -> Bool {
    if NSRunningApplication(processIdentifier: pid)?.isActive ?? false { return true }
    return frontPid() == pid
}
func bringFront(_ pid: pid_t) -> Bool {
    let el = AXUIElementCreateApplication(pid)
    for _ in 0..<3 {
        AXUIElementSetAttributeValue(el, kAXFrontmostAttribute as CFString, kCFBooleanTrue)
        for _ in 0..<15 { usleep(80_000); if isFront(pid) { return true } }
    }
    return false
}
let top = parsed as? [String: Any]
let lease = top?["lease"] as? [String: Any]
let ops: [[String: Any]] = (parsed as? [[String: Any]]) ?? (top?["ops"] as? [[String: Any]]) ?? (top.map { [$0] } ?? [])
let before = snapshot()
var results: [[String: Any]] = []
var ok = true
var leaseInfo: [String: Any] = [:]
var prevPid: pid_t = 0
var leaseStart = Date()
var yieldOnInput = true
if let l = lease {
    let idleNeed = (l["idle_sec"] as? Double) ?? 3.0
    let maxWait = (l["max_wait"] as? Double) ?? 60.0
    yieldOnInput = (l["yield_on_input"] as? Bool) ?? true
    do {
        guard let appId = l["app"] as? String else { throw Fail(msg: "lease.app 이 없음") }
        let target = try findApp(appId)
        let t0 = Date()
        while hidIdle() < idleNeed {
            if Date().timeIntervalSince(t0) > maxWait { throw Fail(msg: "사용자가 입력 중이라 양보함. \(Int(maxWait))초 동안 \(idleNeed)초 이상 쉬는 틈이 없었음. 아무 동작도 하지 않음") }
            usleep(200_000)
        }
        leaseInfo["waited_sec"] = (Date().timeIntervalSince(t0) * 10).rounded() / 10
        prevPid = frontPid()
        if prevPid == 0, let a = NSWorkspace.shared.runningApplications.first(where: { NSRunningApplication(processIdentifier: $0.processIdentifier)?.isActive ?? false }) { prevPid = a.processIdentifier }
        if !isFront(target.processIdentifier) {
            guard bringFront(target.processIdentifier) else {
                _ = bringFront(prevPid)
                throw Fail(msg: "대상 앱을 앞으로 꺼내지 못함. 원래 앱으로 되돌림")
            }
        } else { prevPid = 0 }
        leaseStart = Date()
        usleep(UInt32(((l["settle"] as? Double) ?? 0.4) * 1_000_000))
    } catch let f as Fail { results.append(["step": 0, "op": "lease", "ok": false, "error": f.msg]); ok = false }
    catch { ok = false }
}
if ok {
for (i, op) in ops.enumerated() {
    var r: [String: Any] = ["step": i + 1, "op": (op["op"] as? String) ?? ""]
    if lease != nil && yieldOnInput && hidIdle() < Date().timeIntervalSince(leaseStart) - 0.05 {
        r["ok"] = false; r["error"] = "사용자 입력을 감지해 여기서 멈추고 원래 앱으로 되돌림. 이 단계부터 실행하지 않음"
        results.append(r); ok = false; break
    }
    do {
        let res = try runOp(op)
        r["ok"] = true; r["result"] = res
        if let w = op["wait"] as? Double { usleep(UInt32(w * 1_000_000)) }
    } catch let f as Fail { r["ok"] = false; r["error"] = f.msg; ok = false }
    catch { r["ok"] = false; r["error"] = "\(error)"; ok = false }
    results.append(r)
    if !ok { break }
}
}
if lease != nil {
    leaseInfo["held_ms"] = prevPid != 0 ? Int(Date().timeIntervalSince(leaseStart) * 1000) : 0
    if prevPid != 0 { leaseInfo["restored"] = bringFront(prevPid) }
}
usleep(150_000)
let after = snapshot()
let frontChanged = (before["front"] as? String) != (after["front"] as? String)
var outD: [String: Any] = ["ok": ok, "steps": results, "before": before, "after": after,
         "front_changed": frontChanged,
         "cursor_moved": "\(before["cursor"]!)" != "\(after["cursor"]!)"]
if lease != nil { outD["lease"] = leaseInfo }
jsonOut(outD)
exit(ok ? 0 : 1)
