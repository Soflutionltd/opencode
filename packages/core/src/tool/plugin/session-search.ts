export * as SessionSearchTools from "./session-search.js"

import { ToolFailure } from "@opencode/ai/effect"
import type { Context } from "@opencode/plugin/effect/plugin"
import { Session } from "@opencode/schema/session"
import { Effect, Schema } from "effect"
import { Database } from "../../database/database.js"
import { Flag } from "../../flag.js"
import { SessionMessage } from "../../session/message.js"
import { ProjectMemory } from "../../session/project-memory.js"
import { SessionSearch } from "../../session/search.js"

export const SearchInput = Schema.Struct({
  query: Schema.optionalKey(Schema.String).annotate({
    description: "Distinctive keywords, names, numbers or phrases. Omit to list sessions.",
  }),
  scope: Schema.optionalKey(Schema.Literals(["project", "all"])).annotate({
    description: 'Which sessions to cover: "project" (default) for this project, "all" for all accessible projects.',
  }),
  sessionID: Schema.optionalKey(Session.ID).annotate({
    description: "Search only inside this session within the permitted scope.",
  }),
  directory: Schema.optionalKey(Schema.String).annotate({
    description: "Only sessions in this directory or below it.",
  }),
  subagents: Schema.optionalKey(Schema.Boolean).annotate({
    description: "When listing, include subagent sessions (default false). Searches include them by default.",
  }),
  limit: Schema.optionalKey(Schema.Int).annotate({
    description: "Max sessions. Default 5 when searching (max 20), 20 when listing (max 100).",
  }),
  offset: Schema.optionalKey(Schema.Int.check(Schema.isGreaterThanOrEqualTo(0))).annotate({
    description: "When listing, skip this many sessions.",
  }),
})

export const ReadInput = Schema.Struct({
  sessionID: Session.ID.annotate({ description: "Session to read." }),
  messageID: Schema.optionalKey(SessionMessage.ID).annotate({
    description: "Anchor message, from session.search or a cursor. Omit to start from the newest or oldest message.",
  }),
  direction: Schema.optionalKey(Schema.Literals(["around", "before", "after"])).annotate({
    description:
      'Which messages to read relative to the anchor (default "around"). Without messageID, "around" and "before" read the newest messages and "after" the oldest.',
  }),
  limit: Schema.optionalKey(Schema.Int).annotate({
    description: "Number of messages. Default 7, at most 50.",
  }),
  full: Schema.optionalKey(Schema.Boolean).annotate({
    description: "Request tool details and system messages when allowed. Default false.",
  }),
})

export const Plugin = {
  id: "opencode.tool.session-search",
  effect: Effect.fn("SessionSearchTools.Plugin")(function* (ctx: Context) {
    const search = yield* SessionSearch.Service
    const flags = yield* Flag.Service
    const mode = ProjectMemory.mode()
    const enabled = () => (mode ? mode === "project" : flags.current().sqlite_fts.enabled)
    const decisionScope = mode ? ProjectMemory.scope(ctx.location) : undefined
    if (mode) {
      const database = yield* Database.Service
      const memoryEnabled = ProjectMemory.enabled(ctx.location.directory, mode === "external")
      yield* ctx.session.hook("prompt", (event) =>
        Effect.gen(function* () {
          if (event.metadata) delete event.metadata.arcDecision
          if (event.metadata && Object.keys(event.metadata).length) return
          if (event.prompt.files?.length || event.prompt.agents?.length || event.prompt.skills?.length) return
          if (!ProjectMemory.decision(event.prompt.text) || !(yield* memoryEnabled)) return
          event.metadata = { arcDecision: decisionScope }
        }),
      )
      yield* ctx.session.hook("context", (event) =>
        Effect.gen(function* () {
          const enabled = yield* memoryEnabled
          yield* ProjectMemory.recall(
            database.db,
            search,
            event,
            mode === "project",
            enabled ? decisionScope : undefined,
          )
        }),
      )
    }
    const failure = (error: { readonly message: string }) => new ToolFailure({ message: error.message, error })

    yield* ctx.tool
      .transform((editor) => {
        if (mode) {
          editor.add({
            name: "team",
            description:
              "List other active sessions in this project folder to coordinate work, across models and sections.",
            input: Schema.Struct({}),
            output: SessionSearch.SearchOutput,
            options: { namespace: "opencode.session", codemode: { idempotent: true } },
            execute: (_, context) =>
              search.search({ caller: context.sessionID, active: true, subagents: true }).pipe(
                Effect.map((output) => ({ output })),
                Effect.mapError(failure),
              ),
          })
        }
        if (!enabled()) return
        editor.add({
          name: "search",
          description: mode
            ? "Find related history, decisions and archived messages in this project folder. Describe the decision or use distinctive keywords, then session.read with the returned IDs. All scopes stay in this project."
            : 'Find the user\'s past sessions, in this project unless scope is "all". With query: full-text search over session titles, user and assistant messages, and compaction summaries. Matches any query word, ranked so messages with more and rarer words come first; supports "exact phrase", prefix*, AND, OR, NOT. Returns the best-matching sessions with up to 3 snippets and messageIDs each. Without query: lists sessions, most recently updated first. Filter either way by directory. Follow up with opencode.session.read({ sessionID, messageID }).',
          input: SearchInput,
          output: SessionSearch.SearchOutput,
          options: { namespace: "opencode.session", codemode: { idempotent: true } },
          execute: (input, context) =>
            search
              .search({
                ...input,
                semantic: mode === "project" ? input.query : undefined,
                decisionScope,
                caller: mode ? context.sessionID : undefined,
                projectID: mode || input.scope === "all" ? undefined : ctx.location.project.id,
              })
              .pipe(
                Effect.map((output) => ({ output })),
                Effect.mapError(failure),
              ),
        })
        editor.add({
          name: "read",
          description: mode
            ? "Read user and assistant text and completed summaries from the current project folder. Use a messageID from session.search as an anchor. System messages, commands and tool details are private."
            : 'Read messages from one session, including history from before compaction. With messageID (from opencode.session.search), returns messages around it; direction "before" or "after" reads only one side. Without messageID, reads the newest messages, or the oldest with direction "after". Tool calls are one-line summaries in calls unless full is true. To keep reading, pass older as messageID with direction "before", or newer with direction "after"; pages never repeat.',
          input: ReadInput,
          output: SessionSearch.ReadOutput,
          options: { namespace: "opencode.session", codemode: { idempotent: true } },
          execute: (input, context) =>
            search.read({ ...input, decisionScope, caller: mode ? context.sessionID : undefined }).pipe(
              Effect.map((output) => ({ output })),
              Effect.mapError(failure),
            ),
        })
      })
      .pipe(Effect.orDie)
  }),
}
