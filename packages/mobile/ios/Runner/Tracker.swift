import ActivityKit
import Flutter
import Foundation

@available(iOS 16.2, *)
@MainActor final class Tracker {
  private weak var channel: FlutterMethodChannel?
  private let sandbox: Bool
  private var observers: [String: Task<Void, Never>] = [:]

  init(channel: FlutterMethodChannel, sandbox: Bool) {
    self.channel = channel
    self.sandbox = sandbox
  }

  private func observe(_ activity: Activity<Agent>) {
    let id = activity.id
    func publish(_ token: Data) {
      guard let key = activity.attributes.key else { return }
      channel?.invokeMethod("token", arguments: ["session": activity.attributes.session,
        "computer": activity.attributes.computer, "sandbox": sandbox, "key": key.base64EncodedString(),
        "token": token.map { String(format: "%02x", $0) }.joined()])
    }
    let current = activity.pushToken
    if let current { publish(current) }
    guard observers[id] == nil else { return }
    observers[id] = Task {
      var last = current
      for await token in activity.pushTokenUpdates {
        if Task.isCancelled { return }
        if token != last { publish(token); last = token }
      }
      observers[id] = nil
    }
  }

  func handle(_ call: FlutterMethodCall, _ reply: @escaping FlutterResult) async {
    let activities = Activity<Agent>.activities
    switch call.method {
    case "start":
      guard ActivityAuthorizationInfo().areActivitiesEnabled,
            let args = call.arguments as? [String: String], let session = args["session"],
            let computer = args["computer"], let title = args["title"], let project = args["project"] else {
        return reply(false)
      }
      if let current = activities.first(where: { $0.attributes.session == session && $0.attributes.computer == computer }) {
        observe(current)
        return reply(true)
      }
      let agent = Agent(session: session, computer: computer, title: String(title.prefix(100)),
                        project: String(project.prefix(80)), since: Date(), identifier: UUID())
      guard agent.createKey() else { return reply(false) }
      do {
        let state = Agent.ContentState(phase: "working", line: "")
        let content = ActivityContent(state: state, staleDate: Date().addingTimeInterval(1200))
        observe(try Activity.request(attributes: agent, content: content, pushType: .token))
        reply(true)
      } catch {
        agent.forget()
        reply(false)
      }
    case "resume":
      Agent.prune(keeping: Set(activities.map { $0.attributes.identifier.uuidString }))
      let own = activities.filter { $0.attributes.computer == call.arguments as? String }
      own.forEach(observe)
      reply(own.map { $0.attributes.session })
    case "end", "clear":
      if call.method == "clear" { Agent.prune(keeping: []) }
      for activity in activities where call.method == "clear" || activity.attributes.session == call.arguments as? String {
        observers.removeValue(forKey: activity.id)?.cancel()
        activity.attributes.forget()
        await activity.end(nil, dismissalPolicy: .immediate)
      }
      reply(nil)
    default: reply(FlutterMethodNotImplemented)
    }
  }
}
