export * as SessionInterruptTool from "./session-interrupt.js"

import { ToolFailure } from "@opencode/ai/effect"
import type { Context } from "@opencode/plugin/effect/plugin"
import { Effect, Schema } from "effect"
import { Job } from "../../job.js"
import { Session } from "../../session.js"
import { ProjectMemory } from "../../session/project-memory.js"
import { toolFailure } from "../runtime.js"

export const Input = Schema.Struct({
  sessionID: Session.ID.annotate({ description: "The session to interrupt." }),
})

export const Plugin = {
  id: "opencode.tool.session-interrupt",
  effect: Effect.fn("SessionInterruptTool.Plugin")(function* (ctx: Context) {
    const sessions = yield* Session.Service
    const jobs = yield* Job.Service

    // Cancelled jobs send no completion notice, so nothing wakes these sessions again. They're cancelled before the
    // interrupt, so none finishes in between, and after it, for any the last step started.
    const stop = (sessionID: Session.ID, source?: Session.Info): Effect.Effect<void> =>
      Effect.gen(function* () {
        yield* jobs.cancelSession(sessionID)
        yield* sessions.interrupt(sessionID)
        yield* jobs.cancelSession(sessionID)
        const children = yield* sessions.list({ parentID: sessionID, limit: 1000 }).pipe(Effect.orDie)
        yield* Effect.forEach(
          children.data.filter((child) => !source || ProjectMemory.peers(source, child)),
          (child) => stop(child.id, source),
          { discard: true },
        )
      })

    yield* ctx.tool
      .transform((editor) => {
        editor.add({
          name: "interrupt",
          description: "Interrupt a session, and stop its background commands and subagents too.",
          input: Input,
          output: Schema.String,
          options: { namespace: "opencode.session", codemode: true },
          execute: (input, context) =>
            Effect.gen(function* () {
              const target = yield* sessions.get(input.sessionID)
              const source = ProjectMemory.mode() ? yield* sessions.get(context.sessionID) : undefined
              if (source && !ProjectMemory.peers(source, target))
                return yield* new ToolFailure({ message: "Choose another active session in this project folder." })
              // Interrupting the caller or a session above it would stop this call and the caller's own work.
              let id: Session.ID | undefined = context.sessionID
              while (id) {
                if (id === input.sessionID)
                  return yield* new ToolFailure({ message: "A session can't interrupt itself or a session above it" })
                id = (yield* sessions.get(id)).parentID
              }
              yield* stop(input.sessionID, source)
              return { output: `Interrupted session ${input.sessionID}.` }
            }).pipe(Effect.mapError(toolFailure(`Unable to interrupt session ${input.sessionID}`))),
        })
      })
      .pipe(Effect.orDie)
  }),
}
