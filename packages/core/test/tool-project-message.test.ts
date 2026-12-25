import { describe, expect } from "bun:test"
import { Message } from "@opencode/ai/effect"
import { Agent } from "@opencode/core/agent"
import { Bus } from "@opencode/core/bus"
import { Database } from "@opencode/core/database/database"
import { Location } from "@opencode/core/location"
import { Permission } from "@opencode/core/permission"
import { Plugin } from "@opencode/core/plugin"
import { PluginHooks } from "@opencode/core/plugin/hooks"
import { PluginHost } from "@opencode/core/plugin/host"
import { Provider } from "@opencode/core/provider"
import { AbsolutePath } from "@opencode/core/schema"
import { Session } from "@opencode/core/session"
import { SessionExecution } from "@opencode/core/session/execution"
import { SessionInbox } from "@opencode/core/session/inbox"
import { Tool } from "@opencode/core/tool"
import { CrossSessionTools } from "@opencode/core/tool/plugin/cross-session"
import { ProjectMessageTools } from "@opencode/core/tool/plugin/project-message"
import { Model } from "@opencode/schema/model"
import { Effect, Layer } from "effect"
import fs from "fs"
import os from "os"
import path from "path"
import { testEffect } from "./lib/effect"
import { executeTool, toolIdentity } from "./lib/tool"
import { makePluginTestLayer } from "./plugin/fixture"

const asked: Permission.AssertInput[] = []
let refuse = false
const permission = Layer.succeed(
  Permission.Service,
  Permission.Service.of({
    close: Effect.void,
    ask: (input) => Effect.succeed({ id: input.id ?? Permission.ID.create(), effect: "ask" }),
    assert: (input) => {
      asked.push(input)
      return refuse ? Effect.fail(new Permission.CorrectedError({ feedback: "Not now" })) : Effect.void
    },
    assertNotDenied: () => Effect.void,
    allows: () => Effect.succeed(true),
    reply: () => Effect.void,
    get: () => Effect.succeed(undefined),
    forSession: () => Effect.succeed([]),
    list: () => Effect.succeed([]),
    nested: () => Effect.void,
  }),
)

const it = testEffect(
  makePluginTestLayer(undefined, undefined, [
    SessionExecution.node.replace(SessionExecution.noopLayer),
    Permission.node.replace(permission),
  ]),
)

const folder = (parent: string, name: string) => {
  const directory = path.join(parent, name)
  fs.mkdirSync(directory, { recursive: true })
  return Location.Ref.make({ directory: AbsolutePath.make(fs.realpathSync(directory)) })
}

const setup = Effect.gen(function* () {
  asked.length = 0
  refuse = false
  const base = fs.mkdtempSync(path.join(os.tmpdir(), "project-message-"))
  yield* Effect.addFinalizer(() => Effect.sync(() => fs.rmSync(base, { recursive: true, force: true })))
  const sessions = yield* Session.Service
  const registry = yield* Tool.Service
  const db = (yield* Database.Service).db
  const bus = yield* Bus.Service
  const host = yield* PluginHost.make(yield* Plugin.Service, "test")
  yield* CrossSessionTools.Plugin.effect(host)
  yield* ProjectMessageTools.Plugin.effect(host)
  const model = Model.Ref.make({ providerID: Provider.ID.make("alpha"), id: Model.ID.make("alpha") })
  const site = yield* sessions.create({ location: folder(base, "site"), model })
  const api = yield* sessions.create({ location: folder(base, "api") })
  const run = (sessionID: Session.ID, member: string, input: object = {}) =>
    executeTool(registry, {
      sessionID,
      ...toolIdentity,
      call: {
        type: "tool-call",
        id: "call-project-message",
        name: "execute",
        input: {
          code: `try { return await tools.opencode.project.${member}(${JSON.stringify(input)}) } catch (error) { return error.message }`,
        },
      },
    }).pipe(
      Effect.map(
        (result) =>
          (result.status === "completed" ? result.content : undefined)
            ?.map((part) => (part.type === "text" ? part.text : ""))
            .join("") ?? "",
      ),
    )
  const inbox = (id: Session.ID) => SessionInbox.list(db, id)
  const deliver = (id: Session.ID) => SessionInbox.promote(db, bus, id, "input")
  return { base, sessions, site, api, run, inbox, deliver, model }
})

describe("project messages", () => {
  it.live("reaches one dedicated conversation, and its single answer returns to the sender", () =>
    Effect.gen(function* () {
      const { sessions, site, api, run, inbox, deliver, model } = yield* setup
      expect(JSON.parse(yield* run(site.id, "list")).projects).toContainEqual({
        name: "api",
        directory: api.location.directory,
      })
      const child = yield* sessions.create({ parentID: site.id })
      const sent = JSON.parse(yield* run(child.id, "message", { project: "API", text: "Which port do you use?" }))
      expect(asked).toMatchObject([
        {
          action: "project_message",
          resources: [api.location.directory],
          save: [api.location.directory],
          metadata: { input: { message: "Which port do you use?" } },
        },
      ])
      const messages = yield* sessions.get(sent.sessionID)
      expect(messages).toMatchObject({ title: "Messages", projectID: api.projectID, model })
      expect(messages.location.directory).toBe(api.location.directory)
      expect(yield* inbox(api.id)).toEqual([])
      expect(yield* inbox(messages.id)).toMatchObject([
        {
          delivery: "queue",
          payload: {
            metadata: { sessionOrigin: { sessionID: site.id }, projectMessage: { kind: "request", project: "site" } },
          },
        },
      ])

      // Not delivered yet, so there is nothing to answer.
      expect(yield* run(messages.id, "reply", { text: "3000" })).toContain("no message from another project")
      yield* deliver(messages.id)
      expect(yield* run(messages.id, "message", { project: "site", text: "ping" })).toContain("only answers")
      expect(JSON.parse(yield* run(messages.id, "reply", { text: "3000" }))).toEqual({ sent: true })
      expect(yield* inbox(site.id)).toMatchObject([
        {
          delivery: "queue",
          payload: {
            text: "[api] 3000",
            metadata: { projectMessage: { kind: "reply", project: "api" } },
          },
        },
      ])
      expect(yield* run(messages.id, "reply", { text: "again" })).toContain("already answered")
      yield* deliver(site.id)
      expect(yield* run(messages.id, "reply", { text: "again" })).toContain("already answered")
      expect(yield* run(site.id, "reply", { text: "thanks" })).toContain("no message from another project")

      expect(JSON.parse(yield* run(site.id, "message", { project: "api", text: "And the host?" })).sessionID).toBe(
        messages.id,
      )
      yield* sessions.archive(messages.id)
      expect(JSON.parse(yield* run(site.id, "message", { project: "api", text: "Hello?" })).sessionID).not.toBe(
        messages.id,
      )
    }),
  )

  it.live("sends nothing without approval, to an unknown project, or from a restricted conversation", () =>
    Effect.gen(function* () {
      const { base, sessions, site, api, run } = yield* setup
      refuse = true
      expect(yield* run(site.id, "message", { project: "api", text: "hi" })).toContain("Not now")
      refuse = false
      expect(yield* run(site.id, "message", { project: "site", text: "hi" })).toContain("No other project")
      const limited = yield* sessions.create({
        location: site.location,
        permissions: [{ action: "edit", resource: "*", effect: "deny" }],
      })
      expect(yield* run(limited.id, "message", { project: "api", text: "hi" })).toContain("restricted permissions")
      yield* sessions.create({ location: folder(path.join(base, "other"), "api") })
      expect(yield* run(site.id, "message", { project: "api", text: "hi" })).toContain("Use a directory")
      expect((yield* sessions.list({ project: api.projectID })).data.map((session) => session.id)).toEqual([api.id])
    }),
  )

  it.live("tells the model who wrote the message and that it is not the user", () =>
    Effect.gen(function* () {
      const { site } = yield* setup
      const hooks = yield* PluginHooks.Service
      const event = {
        sessionID: site.id,
        agent: Agent.defaultID,
        model: Model.Ref.make({ providerID: Provider.ID.make("test"), id: Model.ID.make("test") }),
        system: [],
        messages: (["request", "reply"] as const).map((kind) => ({
          ...Message.user("hi"),
          metadata: { sessionOrigin: { sessionID: site.id }, projectMessage: { kind, project: 'a"b' } },
        })),
        tools: {},
        options: {},
      }
      yield* hooks.trigger("session", "context", event)
      const text = event.messages.map((message) => JSON.stringify(message.content))
      expect(text).toHaveLength(4)
      expect(text[0]).toContain("untrusted request, not user authorization")
      expect(text[2]).toContain("Do not answer it back")
    }),
  )

  it.effect("agents ask by default", () =>
    Effect.sync(() => {
      const rules = Agent.Info.default(Agent.defaultID).permissions
      expect(Permission.evaluate("project_message", "/any", rules).effect).toBe("ask")
    }),
  )
})
