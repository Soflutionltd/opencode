//! The conversations of `perf/tab-switch.md`: three heavy tabs, and a long sidebar.
use crate::repo::Failed;
use serde_json::{Map, Value, json};
use std::path::Path;

const NOW: u64 = 1_792_659_400_000;
const TABS: [&str; 3] = ["ses_profile_tab1", "ses_profile_tab2", "ses_profile_tab3"];
const PROJECT: &str = "project_profile";
const TEXT: &str = "# Review the change\n\nA **completed** response with `inline code`, [documentation](https://example.com), and a list.\n\n- Keep the cached page.\n- Refresh after a stream gap.\n\n```typescript\nexport function open(id: string) {\n  return pages.get(id)\n}\n```\n\n| Field | Value |\n| --- | --- |\n| Ready | Yes |\n\n";

fn worktree(index: usize) -> String {
    format!("/workspace/worktrees/example-project/long-lived-feature-branch-{index:05}")
}

fn message(tab: usize, index: usize, count: usize) -> Value {
    let id = format!("msg_profile_{tab}_{index:05}");
    let created = NOW - (count - index) as u64 * 1000;
    if index.is_multiple_of(12) {
        let text = format!("Review change {} in tab {}.", index / 12, tab + 1);
        return json!({ "id": id, "type": "user", "text": text, "time": { "created": created } });
    }
    let text = TEXT.repeat(12);
    json!({
        "id": id, "type": "assistant", "agent": "build",
        "model": { "id": "example", "providerID": "example" },
        "time": { "created": created, "completed": created + 500 }, "finish": "stop",
        "content": [
            { "type": "text", "text": format!("Tab {}, step {index}.\n\n{text}", tab + 1) },
            { "type": "tool", "id": format!("call_{tab}_{index}"), "name": "execute", "executed": true,
              "state": {
                  "status": "completed",
                  "input": { "code": "return await tools.read({path:\"src/example.ts\"})" },
                  "content": [{ "type": "text", "text": text.repeat(16) }],
              } },
            { "type": "tool", "id": format!("edit_{tab}_{index}"), "name": "edit", "executed": true,
              "state": {
                  "status": "completed",
                  "input": {
                      "filePath": "/workspace/example.ts",
                      "oldString": "return read(id)",
                      "newString": "return pages.get(id)",
                  },
              } },
        ],
    })
}

pub fn run(out: &Path, count: &str, worktrees: &str) -> Result<(), Failed> {
    let number = |own: &str| {
        own.parse::<usize>()
            .map_err(|error| format!("{own}: {error}"))
    };
    let (count, worktrees) = (number(count)?, number(worktrees)?);
    let messages = TABS.iter().enumerate().map(|(tab, id)| {
        let own = (0..count).map(|index| message(tab, index, count));
        ((*id).to_owned(), own.collect())
    });
    let messages = messages.collect::<Map<_, _>>();
    let ids = TABS.iter().map(|id| (*id).to_owned());
    let ids = ids.chain((0..1497).map(|index| format!("ses_sidebar_{index}")));
    let sessions = ids.enumerate().map(|(index, id)| {
        let place = index
            .checked_rem(worktrees)
            .map_or_else(|| "/workspace".into(), worktree);
        json!({
            "id": id, "title": format!("Heavy tab {}", index + 1),
            "projectID": if worktrees > 0 { PROJECT } else { "" },
            "location": { "directory": place },
            "time": { "created": NOW - 500_000, "updated": NOW, "idle": NOW, "viewed": NOW },
        })
    });
    let sessions = sessions.collect::<Vec<_>>();
    let mut projects = Vec::new();
    if worktrees > 0 {
        let own = (0..worktrees).map(worktree).collect::<Vec<_>>();
        projects.push(json!({ "id": PROJECT, "canonical": "/workspace/main", "vcs": "git", "sandboxes": own }));
    }
    let whole = json!({
        "now": NOW, "home": "/workspace", "projects": projects, "tabs": TABS, "open": TABS[0],
        "messages": messages, "sessions": sessions,
    });
    std::fs::write(out, whole.to_string()).map_err(|error| format!("{}: {error}", out.display()))
}
