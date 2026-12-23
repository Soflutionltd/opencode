import AppKit
import WebKit

// The web view only renders signed local resources. Neither a URL nor an executable
// is accepted from the renderer. Model content is always sent as structured data.
final class Assistant: NSObject, NSApplicationDelegate, WKScriptMessageHandlerWithReply, WKNavigationDelegate, NSWindowDelegate {
    private let resources = URL(fileURLWithPath: CommandLine.arguments[0]).deletingLastPathComponent()
        .deletingLastPathComponent().appendingPathComponent("Resources")
    private let worker = DispatchQueue(label: "ArcCode.Settings")
    private var window: NSWindow!
    private var web: WKWebView!
    private var folder = CommandLine.arguments[1]
    private let french = CommandLine.arguments[2] == "fr"
    private var active: Process?

    func applicationDidFinishLaunching(_ notification: Notification) {
        let config = WKWebViewConfiguration()
        config.websiteDataStore = .nonPersistent()
        config.userContentController.addScriptMessageHandler(self, contentWorld: .page, name: "arc")
        web = WKWebView(frame: .zero, configuration: config)
        web.navigationDelegate = self
        window = NSWindow(contentRect: NSRect(x:0,y:0,width:1100,height:770),
            styleMask:[.titled,.closable,.resizable,.miniaturizable],backing:.buffered,defer:false)
        window.title = french ? "ArcCode • Paramètres" : "ArcCode • Settings"
        window.minSize = NSSize(width:750,height:540)
        window.isReleasedWhenClosed = false
        window.delegate = self
        window.contentView = web
        let ui = resources.appendingPathComponent("Arc")
        web.loadFileURL(ui.appendingPathComponent("index.html"),allowingReadAccessTo:ui)
        window.center()
        window.makeKeyAndOrderFront(nil)
        if !CommandLine.arguments.contains("--preview") { NSApp.activate(ignoringOtherApps:true) }
    }

    func webView(_ view:WKWebView, decidePolicyFor action: WKNavigationAction,
                 decisionHandler: @escaping (WKNavigationActionPolicy)->Void) {
        let local = action.request.url?.standardizedFileURL == resources.appendingPathComponent("Arc/index.html").standardizedFileURL
        decisionHandler(local && action.targetFrame?.isMainFrame == true ? .allow : .cancel)
    }

    func windowWillClose(_ notification: Notification) {
        active?.terminate()
        NSApp.terminate(nil)
    }

    func userContentController(_ controller:WKUserContentController,didReceive message:WKScriptMessage,
                               replyHandler: @escaping (Any?,String?)->Void) {
        guard message.frameInfo.isMainFrame, let cmd = message.body as? [String:Any],
              let op = cmd["op"] as? String else { return replyHandler(nil,"request") }
        if op == "init" {
            return replyHandler(["fr":french,"page":CommandLine.arguments[3],"folder":folder],nil)
        }
        if op == "close" { replyHandler(true,nil); window.close(); return }
        if op == "folder" || op == "skill" {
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
        task.executableURL = resources.appendingPathComponent("opencode-cli")
        task.arguments = ["--arc-settings",folder]
        task.currentDirectoryURL = resources
        task.environment = ["HOME":NSHomeDirectory(),"PATH":"/usr/bin:/bin:/usr/sbin:/sbin"]
        let input = Pipe(), output = Pipe()
        task.standardInput = input
        task.standardOutput = output
        task.standardError = FileHandle.nullDevice
        active = task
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

guard CommandLine.arguments.count >= 4 else { exit(2) }
let app = NSApplication.shared
let assistant = Assistant()
app.setActivationPolicy(.accessory)
app.delegate = assistant
app.run()
