import { describe, expect, test } from "bun:test"
import path from "node:path"
import { DateTime, Effect, Layer, Schema } from "effect"
import { Message } from "@opencode/ai/effect"
import { Agent } from "@opencode/core/agent"
import { PluginHooks } from "@opencode/core/plugin/hooks"
import { Provider } from "@opencode/core/provider"
import { Model } from "@opencode/schema/model"
import { withEnv } from "./fixture/env"
import { ArcControl } from "@opencode/util/arc-control"
import { Bus } from "@opencode/core/bus"
import { Config } from "@opencode/core/config"
import { Database } from "@opencode/core/database/database"
import { Location } from "@opencode/core/location"
import { Plugin } from "@opencode/core/plugin"
import { PluginHost } from "@opencode/core/plugin/host"
import { Project } from "@opencode/core/project"
import { ProjectTable } from "@opencode/core/project/sql"
import { AbsolutePath } from "@opencode/core/schema"
import { Session } from "@opencode/core/session"
import { SessionMessage } from "@opencode/core/session/message"
import { ProjectMemory } from "@opencode/core/session/project-memory"
import { SessionSearch } from "@opencode/core/session/search"
import { SessionSearchIndex } from "@opencode/core/session/search-index"
import { SessionMessageTable, SessionTable } from "@opencode/core/session/sql"
import { Tool } from "@opencode/core/tool"
import { SessionSearchTools } from "@opencode/core/tool/plugin/session-search"
import { Document, Event, Info } from "@opencode/schema/config"
import { ConfigExperimental } from "@opencode/schema/config/experimental"
import { testEffect } from "./lib/effect"
import { drain } from "./lib/clock"
import { codeModeListings, executeTool, toolIdentity } from "./lib/tool"
import { makePluginTestLayer } from "./plugin/fixture"

const callerSession = Session.ID.make("ses_caller")
const targetSession = Session.ID.make("ses_target")
const targetMessage = SessionMessage.ID.make("msg_target")
const encode = Schema.encodeSync(SessionMessage.Info)

const documents = (on?: boolean) =>
  on === undefined
    ? []
    : [new Document({ type: "document", info: new Info({ experimental: new ConfigExperimental.Info({ sqlite_fts: on }) }) })]

const it = testEffect(SessionSearch.layer.pipe(Layer.provideMerge(makePluginTestLayer())))

const paths = (registry: Tool.Interface) =>
  registry
    .snapshot()
    .pipe(
      Effect.map((snapshot) =>
        snapshot.codeModeCatalog ? codeModeListings(snapshot.codeModeCatalog).map((tool) => tool.path) : [],
      ),
    )

const runCode = (registry: Tool.Interface, code: string) =>
  executeTool(registry, {
    sessionID: callerSession,
    ...toolIdentity,
    call: { type: "tool-call", id: `call-${code.length}`, name: "execute", input: { code } },
  })

describe("SessionSearchTools", () => {
  test("extracts only short affirmative project decisions", () => {
    for (const text of [
      "Je valide SQLite pour le cache.",
      "We decided to use Rust.",
      "Décision : garder le mode local.",
    ]) {
      expect(ProjectMemory.decision(text)).toBe(text)
    }
    for (const text of [
      "Oui",
      "Décision : SQLite refusée",
      "Décision : option annulée",
      "Je valide ce choix sous réserve du test",
      "Je valide le code PIN 1234",
      "Je confirme mon OTP",
      "Je confirme le choix à condition de vérifier",
      "Je ne valide pas cette proposition",
      "Je valide si le test passe",
      "Decision: rejected",
      "Je valide la clé secrète",
      "Decision: token value",
      "Decision: use this?",
      "Decision: sample\nignored",
      "Decision: " + "a".repeat(250),
    ]) {
      expect(ProjectMemory.decision(text)).toBeUndefined()
    }
  })
  for (const mode of ["project", "external"]) {
    it.effect(`ArcCode ${mode} mode scopes model context and team discovery`, () =>
      withEnv({ ARCCODE_MEMORY: mode }, () =>
        Effect.gen(function* () {
          const db = (yield* Database.Service).db
          const hooks = yield* PluginHooks.Service
          const tools = yield* Tool.Service
          const config = yield* Config.Test
          yield* config.setEntries(documents(mode === "external"))
          yield* SessionSearchTools.Plugin.effect(yield* PluginHost.make(yield* Plugin.Service, "test"))
          const catalog = yield* paths(tools)
          expect(catalog).toContain("opencode.session.team")
          expect(catalog.includes("opencode.session.search")).toBe(mode === "project")
          expect(catalog.includes("opencode.session.read")).toBe(mode === "project")
          const project = Project.ID.global
          yield* db
            .insert(ProjectTable)
            .values({ id: project, worktree: AbsolutePath.make("/project"), sandboxes: [] })
            .onConflictDoNothing()
            .run()
          const foreign = Session.ID.make("ses_other")
          for (const id of [callerSession, targetSession, foreign, Session.ID.make("ses_active")]) {
            yield* db
              .insert(SessionTable)
              .values({
                id,
                project_id: project,
                directory: id === foreign ? "/other" : "/project",
                slug: id,
                title: id,
                version: "test",
                time_created: 100,
                time_updated: 200,
                time_archived: id === targetSession ? 300 : null,
                time_busy: id === targetSession ? null : 150,
              })
              .run()
            const message = SessionMessage.User.make({
              id: SessionMessage.ID.make("msg_" + id),
              type: "user",
              text: "walrus " + id,
              time: { created: DateTime.makeUnsafe(100) },
            })
            const { id: _, type, ...body } = encode(message)
            yield* db
              .insert(SessionMessageTable)
              .values({
                id: message.id,
                type,
                session_id: id,
                seq: 1,
                time_created: 100,
                time_updated: 100,
                data: body,
              })
              .run()
          }
          const submit = (text: string, metadata?: Record<string, unknown>) =>
            hooks.trigger("session", "prompt", {
              sessionID: targetSession,
              messageID: SessionMessage.ID.create(),
              prompt: { text },
              metadata,
              delivery: "steer",
            })
          const decision = "Je valide SQLite pour le cache."
          expect(
            (yield* submit(decision, { sessionOrigin: { sessionID: callerSession } })).metadata?.arcDecision,
          ).toBeUndefined()
          expect((yield* submit("Maybe later", { arcDecision: true })).metadata?.arcDecision).toBeUndefined()
          const marked = yield* submit(decision)
          expect(marked.metadata?.arcDecision).toMatch(/^[a-f0-9]{64}$/)
          const writer = mode === "project" ? targetSession : Session.ID.make("ses_active")
          for (const [id, text, seq, metadata] of [
            [writer, decision, 2, marked.metadata],
            [foreign, "Decision: forbidden folder.", 2, marked.metadata],
            [writer, "Decision: movedword from previous folder.", 3, { arcDecision: "old-scope" }],
          ] as const) {
            const message = SessionMessage.User.make({
              id: SessionMessage.ID.create(),
              type: "user",
              metadata,
              text,
              time: { created: DateTime.makeUnsafe(120) },
            })
            const { id: _, type, ...body } = encode(message)
            yield* db
              .insert(SessionMessageTable)
              .values({ id: message.id, type, session_id: id, seq, time_created: 120, time_updated: 120, data: body })
              .run()
          }
          yield* SessionSearchIndex.ensure(db)
          while (!(yield* SessionSearchIndex.buildChunk(db)).done) {}
          const event = {
            sessionID: callerSession,
            agent: Agent.defaultID,
            model: Model.Ref.make({ providerID: Provider.ID.make("test"), id: Model.ID.make("test") }),
            system: [],
            messages: [Message.user("walrus")],
            tools: {},
            options: {},
          }
          yield* hooks.trigger("session", "context", event)
          const context = JSON.stringify(event.messages)
          expect(context).toContain("ses_active")
          expect(context.includes(targetSession)).toBe(mode === "project")
          expect(context).not.toContain(foreign)
          expect(JSON.stringify(event.system)).not.toContain(targetSession)
          expect(event.messages.at(-1)).toEqual(Message.user("walrus"))
          const recall = { ...event, messages: [Message.user("Continue")], system: [] }
          yield* hooks.trigger("session", "context", recall)
          expect(JSON.stringify(recall.messages)).toContain(decision)
          expect(JSON.stringify(recall.messages)).not.toContain("forbidden folder")
          expect(JSON.stringify(recall.system)).not.toContain(decision)
          expect(JSON.stringify(recall.messages)).not.toContain("movedword")
          const location = yield* Location.Service
          const folders = yield* Effect.promise(() => ArcControl.paths(location.directory, mode === "external"))
          const home = process.env.OPENCODE_TEST_HOME
          if (!home || !folders.root.startsWith(home + path.sep)) throw new Error("Expected an isolated home")
          yield* Effect.promise(() =>
            ArcControl.write(folders.project, "settings.json", JSON.stringify({ ...ArcControl.empty, memory: false })),
          )
          expect((yield* submit(decision)).metadata?.arcDecision).toBeUndefined()
          const disabled = { ...event, messages: [Message.user("SQLite")], system: [] }
          yield* hooks.trigger("session", "context", disabled)
          expect(JSON.stringify(disabled.messages)).not.toContain(decision)
          if (mode === "external") return
          const moved = yield* runCode(tools, 'return await tools.opencode.session.search({ query: "movedword" })')
          expect(moved.status).toBe("completed")
          expect(JSON.stringify(moved.content)).not.toContain("movedword")
          const read = yield* runCode(tools, `return await tools.opencode.session.read({sessionID:"${writer}"})`)
          expect(read.status).toBe("completed")
          expect(JSON.stringify(read.content)).not.toContain("movedword")
          const response = yield* runCode(
            tools,
            'return await tools.opencode.session.search({ query: "walrus", scope: "all" })',
          )
          expect(response.status).toBe("completed")
          expect(JSON.stringify(response.content)).toContain(targetSession)
          expect(JSON.stringify(response.content)).not.toContain(foreign)
        }),
      ),
    )
  }

  it.live("registers session_search and session_read only when sqlite_fts is enabled, and reloads on config.updated", () =>
    Effect.gen(function* () {
      const bus = yield* Bus.Service
      const config = yield* Config.Test
      const plugins = yield* Plugin.Service
      const tools = yield* Tool.Service
      yield* config.setEntries(documents(false))
      yield* SessionSearchTools.Plugin.effect(yield* PluginHost.make(plugins, "test"))

      expect(yield* paths(tools)).not.toContain("opencode.session.search")
      expect(yield* paths(tools)).not.toContain("opencode.session.read")

      yield* config.setEntries(documents(true))
      yield* bus.publish(Event.Updated, {})
      const deadline = Date.now() + 5_000
      while (!(yield* paths(tools)).includes("opencode.session.search") && Date.now() < deadline) {
        yield* Effect.sleep("5 millis")
      }

      expect(yield* paths(tools)).toContain("opencode.session.search")
      expect(yield* paths(tools)).toContain("opencode.session.read")

      const listed = yield* tools.list()
      const searchTool = listed.find((def) => def.name === "search")
      const readTool = listed.find((def) => def.name === "read")
      expect(searchTool?.options?.namespace).toBe("opencode.session")
      expect(searchTool?.options?.codemode).toEqual({ idempotent: true })
      expect(readTool?.options?.namespace).toBe("opencode.session")
      expect(readTool?.options?.codemode).toEqual({ idempotent: true })
    }),
  )

  it.effect("executes session_search and session_read through Code Mode", () =>
    Effect.gen(function* () {
      const db = (yield* Database.Service).db
      const config = yield* Config.Test
      const plugins = yield* Plugin.Service
      const tools = yield* Tool.Service
      const location = yield* Location.Service

      const elsewhere = Project.ID.make("prj_elsewhere")
      yield* db
        .insert(ProjectTable)
        .values([
          { id: location.project.id, worktree: AbsolutePath.make(location.directory), sandboxes: [] },
          { id: elsewhere, worktree: AbsolutePath.make("/elsewhere"), sandboxes: [] },
        ])
        .onConflictDoNothing()
        .run()
        .pipe(Effect.orDie)
      yield* db
        .insert(SessionTable)
        .values({
          id: Session.ID.make("ses_elsewhere"),
          project_id: elsewhere,
          slug: "elsewhere",
          directory: "/elsewhere",
          title: "Walrus elsewhere",
          version: "test",
          time_created: 1_700_000_000_000,
          time_updated: 1_700_000_000_000,
        })
        .run()
        .pipe(Effect.orDie)
      yield* db
        .insert(SessionTable)
        .values({
          id: targetSession,
          project_id: location.project.id,
          slug: "target",
          directory: "/project",
          title: "Walrus notes",
          version: "test",
          time_created: 1_700_000_000_000,
          time_updated: 1_700_000_000_000,
        })
        .run()
        .pipe(Effect.orDie)
      const message = SessionMessage.User.make({
        id: targetMessage,
        type: "user",
        text: "We decided on compact walrus layout",
        time: { created: DateTime.makeUnsafe(1_700_000_000_000) },
      })
      const { id: _, type, ...data } = encode(message)
      yield* db
        .insert(SessionMessageTable)
        .values({
          id: targetMessage,
          session_id: targetSession,
          type,
          seq: 1,
          time_created: 1_700_000_000_000,
          time_updated: 1_700_000_000_000,
          data,
        })
        .run()
        .pipe(Effect.orDie)
      yield* SessionSearchIndex.ensure(db)
      while (!(yield* SessionSearchIndex.buildChunk(db)).done) {}

      yield* config.setEntries(documents(true))
      const bus = yield* Bus.Service
      yield* bus.publish(Event.Updated, {})
      yield* drain
      yield* SessionSearchTools.Plugin.effect(yield* PluginHost.make(plugins, "test"))

      // Defaults to the caller's project; scope: "all" widens it.
      const searched = yield* runCode(tools, `return await tools.opencode.session.search({ query: "walrus" })`)
      expect(searched.status).toBe("completed")
      const scoped = JSON.parse(searched.content?.[0]?.type === "text" ? searched.content[0].text : "")
      expect(scoped.results.map((r: { sessionID: string }) => r.sessionID)).toEqual([targetSession])
      const everywhere = yield* runCode(tools, `return await tools.opencode.session.search({ query: "walrus", scope: "all" })`)
      const all = JSON.parse(everywhere.content?.[0]?.type === "text" ? everywhere.content[0].text : "")
      expect(all.results.map((r: { sessionID: string }) => r.sessionID).toSorted()).toEqual(["ses_elsewhere", targetSession].toSorted())

      const read = yield* runCode(
        tools,
        `return await tools.opencode.session.read({ sessionID: ${JSON.stringify(targetSession)}, messageID: ${JSON.stringify(targetMessage)} })`,
      )
      expect(read.status).toBe("completed")
      expect(JSON.parse(read.content?.[0]?.type === "text" ? read.content[0].text : "")).toMatchObject({
        session: { sessionID: targetSession },
        messages: [{ messageID: targetMessage, text: "We decided on compact walrus layout" }],
      })
    }),
  )
})
