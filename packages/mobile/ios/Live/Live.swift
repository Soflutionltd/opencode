import ActivityKit
import SwiftUI
import WidgetKit

@main
struct Live: Widget {
  private func status(_ context: ActivityViewContext<Agent>) -> String {
    let french = Locale.preferredLanguages.first?.hasPrefix("fr") == true
    if context.isStale { return french ? "En attente de nouvelles du Mac" : "Waiting for the Mac" }
    switch context.state.phase {
    case "question": return french ? "Question en attente" : "Question waiting"
    case "approval": return french ? "Autorisation requise" : "Approval required"
    case "done": return french ? "Terminé" : "Done"
    default: return french ? "En cours" : "Working"
    }
  }

  private var mark: some View {
    Text(verbatim: "A").font(.headline).foregroundStyle(.white).frame(width: 24, height: 24)
      .background(Color(red: 0.42, green: 0.31, blue: 0.88), in: RoundedRectangle(cornerRadius: 7))
  }

  var body: some WidgetConfiguration {
    ActivityConfiguration(for: Agent.self) { context in
      VStack(alignment: .leading, spacing: 6) {
        HStack {
          mark
          Text(context.attributes.title).font(.headline).lineLimit(1).privacySensitive()
          Spacer()
          if context.state.phase == "working" && !context.isStale {
            Text(context.attributes.since, style: .relative).font(.caption).foregroundStyle(.secondary)
          }
        }
        Text(status(context)).font(.subheadline.weight(.medium))
        if !context.isStale, let detail = context.attributes.detail(context.state.line) {
          Text(detail).font(.subheadline).lineLimit(2).privacySensitive()
        }
        if !context.attributes.project.isEmpty {
          Text(context.attributes.project).font(.caption).foregroundStyle(.secondary).lineLimit(1).privacySensitive()
        }
      }.padding(16)
    } dynamicIsland: { context in
      DynamicIsland {
        DynamicIslandExpandedRegion(.leading) { mark }
        DynamicIslandExpandedRegion(.center) { Text(context.attributes.title).lineLimit(1).privacySensitive() }
        DynamicIslandExpandedRegion(.bottom) { Text(status(context)) }
      } compactLeading: { mark } compactTrailing: {
        Image(systemName: context.state.phase == "working" ? "clock" : context.state.phase == "done" ? "checkmark" : "questionmark.circle")
      } minimal: { mark }
    }
  }
}
