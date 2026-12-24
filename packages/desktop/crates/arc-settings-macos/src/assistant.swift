import AppKit
import WebKit

// This entry point receives only the container belonging to the initiating Rune window.
// AppKit retains the child, WebKit retains its message handler, and neither retains the host.
@_cdecl("arc_settings_attach")
public func attach(_ pointer: UnsafeMutableRawPointer, _ directory: UnsafePointer<CChar>,
                   _ language: UnsafePointer<CChar>, _ section: UnsafePointer<CChar>) -> Bool {
    guard Thread.isMainThread, let executable = Bundle.main.executableURL else { return false }
    let host = Unmanaged<NSView>.fromOpaque(pointer).takeUnretainedValue()
    let resources = executable.deletingLastPathComponent().deletingLastPathComponent()
        .appendingPathComponent("Resources")
    let settings = executable.deletingLastPathComponent().appendingPathComponent("arccode-settings")
    let ui = resources.appendingPathComponent("Arc")
    let index = ui.appendingPathComponent("index.html")
    let page = String(cString: section)
    guard ["extensions", "rules", "memory", "browser"].contains(page),
          FileManager.default.isReadableFile(atPath: index.path),
          FileManager.default.isExecutableFile(atPath: settings.path)
    else { return false }
    let bridge = Assistant(resources: resources, settings: settings, folder: String(cString: directory),
                           french: String(cString: language) == "fr", page: page)
    let config = WKWebViewConfiguration()
    config.websiteDataStore = .nonPersistent()
    config.userContentController.addScriptMessageHandler(bridge, contentWorld: .page, name: "arc")
    let web = WKWebView(frame: host.bounds, configuration: config)
    web.navigationDelegate = bridge
    web.autoresizingMask = [.width, .height]
    host.addSubview(web)
    web.loadFileURL(index, allowingReadAccessTo: ui)
    return true
}

private final class Assistant: NSObject, WKScriptMessageHandlerWithReply, WKNavigationDelegate {
    private let resources: URL
    private let settings: URL
    private let worker = DispatchQueue(label: "ArcCode.Settings")
    private var folder: String
    private let french: Bool
    private let page: String

    init(resources: URL, settings: URL, folder: String, french: Bool, page: String) {
        self.resources = resources
        self.settings = settings
        self.folder = folder
        self.french = french
        self.page = page
    }

    func webView(_ view:WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy)->Void) {
        let local = action.request.url?.standardizedFileURL == resources.appendingPathComponent("Arc/index.html").standardizedFileURL
        decisionHandler(local && action.targetFrame?.isMainFrame == true ? .allow : .cancel)
    }

    func userContentController(_ controller:WKUserContentController,didReceive message:WKScriptMessage,
                               replyHandler: @escaping (Any?,String?)->Void) {
        guard message.frameInfo.isMainFrame, let cmd = message.body as? [String:Any],
              let op = cmd["op"] as? String else { return replyHandler(nil,"request") }
        if op == "init" {
            return replyHandler(["fr":french,"page":page,"folder":folder],nil)
        }
        if op == "folder" || op == "skill" {
            guard let window = message.webView?.window else { return replyHandler(nil,"window") }
            let panel = NSOpenPanel()
            panel.canChooseDirectories = true
            panel.canChooseFiles = false
            panel.beginSheetModal(for: window) { answer in
                guard answer == .OK, let url = panel.url else { return replyHandler("",nil) }
                if op == "folder" { self.folder = url.path }
                replyHandler(url.path,nil)
            }
            return
        }
        if op == "export", let notes = cmd["notes"] as? String {
            guard let window = message.webView?.window else { return replyHandler(nil,"window") }
            let panel = NSSavePanel()
            panel.nameFieldStringValue = "ArcCode.json"
            panel.beginSheetModal(for:window) { answer in
                guard answer == .OK, let url = panel.url else { return replyHandler(false,nil) }
                do { try notes.write(to:url,atomically:true,encoding:.utf8); replyHandler(true,nil) }
                catch { replyHandler(nil,"export") }
            }
            return
        }
        guard let payload = try? JSONSerialization.data(withJSONObject:cmd), payload.count < 1048576 else {
            return replyHandler(nil,"payload")
        }
        let task = Process()
        task.executableURL = settings
        task.arguments = ["--arc-settings",folder]
        task.currentDirectoryURL = resources
        task.environment = ["HOME":NSHomeDirectory(),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin"]
        let input = Pipe(), output = Pipe()
        task.standardInput = input
        task.standardOutput = output
        task.standardError = FileHandle.nullDevice
        worker.async {
            do {
                try task.run()
                try input.fileHandleForWriting.write(contentsOf:payload)
                try input.fileHandleForWriting.close()
                let bytes = output.fileHandleForReading.readDataToEndOfFile()
                task.waitUntilExit()
                let reply = try JSONSerialization.jsonObject(with:bytes)
                DispatchQueue.main.async { replyHandler(reply,nil) }
            } catch { DispatchQueue.main.async { replyHandler(nil,"settings") } }
        }
    }
}
