import { describe, expect } from "bun:test"
import { eq, sql } from "drizzle-orm"
import { DateTime, Effect, Schema } from "effect"
import { TestClock } from "effect/testing"
import { Agent } from "@opencode/core/agent"
import { Database } from "@opencode/core/database/database"
import { AppNodeBuilder } from "@opencode/core/effect/app-node-builder"
import { Model } from "@opencode/core/model"
import { Project } from "@opencode/core/project"
import { ProjectTable } from "@opencode/core/project/sql"
import { Provider } from "@opencode/core/provider"
import { AbsolutePath } from "@opencode/core/schema"
import { Session } from "@opencode/core/session"
import { SessionMessage } from "@opencode/core/session/message"
import { Workspace } from "@opencode/schema/workspace"
import { SemanticMemory } from "@opencode/core/session/semantic-memory"
import { SessionSearch } from "@opencode/core/session/search"
import { SessionSearchIndex } from "@opencode/core/session/search-index"
import { SessionMessageTable, SessionPartTable, SessionTable } from "@opencode/core/session/sql"
import { LayerNode } from "@opencode/util/effect/layer-node"
import { testEffect } from "./lib/effect"

const it = testEffect(AppNodeBuilder.build(LayerNode.group([Database.node, SessionSearch.node])))

const encode = Schema.encodeSync(SessionMessage.Info)
const encodePart = Schema.encodeSync(SessionMessage.AssistantContent)
const model = { id: Model.ID.make("model"), providerID: Provider.ID.make("provider") }
const msg = (value: string) => SessionMessage.ID.make(`msg_${value}`)
const ses = (value: string) => Session.ID.make(`ses_${value}`)

const DAY = 86_400_000
const NOW = Date.parse("2026-11-20T12:00:00Z")

const user = (value: string, text: string, created = NOW) =>
  SessionMessage.User.make({ id: msg(value), type: "user", text, time: { created: DateTime.makeUnsafe(created) } })

const assistant = (value: string, content: SessionMessage.AssistantContent[], created = NOW) =>
  SessionMessage.Assistant.make({
    id: msg(value),
    type: "assistant",
    agent: Agent.defaultID,
    model,
    content,
    time: { created: DateTime.makeUnsafe(created), completed: DateTime.makeUnsafe(created) },
  })

const textPart = (value: string) => SessionMessage.AssistantText.make({ type: "text", text: value })

const toolPart = (id: string, name: string, input: Record<string, unknown>, output: string, isError = false) =>
  SessionMessage.AssistantTool.make({
    type: "tool",
    id,
    name,
    state: isError
      ? SessionMessage.ToolStateError.make({
          status: "error",
          input,
          error: { type: "unknown", message: output },
        })
      : SessionMessage.ToolStateCompleted.make({
          status: "completed",
          input,
          content: [{ type: "text", text: output }],
        }),
    time: { created: DateTime.makeUnsafe(NOW) },
  })

const setup = Effect.gen(function* () {
  yield* TestClock.setTime(NOW)
  const db = (yield* Database.Service).db
  const search = yield* SessionSearch.Service
  yield* db
    .insert(ProjectTable)
    .values({ id: Project.ID.global, worktree: AbsolutePath.make("/project"), sandboxes: [] })
    .run()
    .pipe(Effect.orDie)

  const addSession = (input: {
    id: string
    title?: string | null
    directory?: string
    parentID?: string
    created?: number
    updated?: number
  }) =>
    db
      .insert(SessionTable)
      .values({
        id: ses(input.id),
        project_id: Project.ID.global,
        parent_id: input.parentID ? ses(input.parentID) : null,
        slug: input.id,
        directory: input.directory ?? "/project",
        title: input.title === undefined ? null : input.title,
        version: "test",
        time_created: input.created ?? NOW,
        time_updated: input.updated ?? input.created ?? NOW,
      })
      .run()
      .pipe(Effect.orDie)

  const addMessages = (sessionID: string, messages: SessionMessage.Info[], from = 1) =>
    Effect.forEach(messages, (message, index) => {
      const { id: _, type, ...data } = encode(message)
      const created = DateTime.toEpochMillis(message.time.created)
      return db
        .insert(SessionMessageTable)
        .values({
          id: message.id,
          session_id: ses(sessionID),
          type,
          seq: from + index,
          time_created: created,
          time_updated: created,
          data,
        })
        .run()
        .pipe(Effect.orDie)
    })

  const addParts = (sessionID: string, messageID: string, parts: SessionMessage.AssistantContent[]) =>
    db
      .insert(SessionPartTable)
      .values(
        parts.map((part, ordinal) => ({
          message_id: msg(messageID),
          session_id: ses(sessionID),
          ordinal,
          type: part.type,
          call_id: part.type === "tool" ? part.id : null,
          time_created: NOW,
          time_updated: NOW,
          data: encodePart(part),
        })),
      )
      .run()
      .pipe(Effect.orDie)

  const buildIndex = Effect.gen(function* () {
    yield* SessionSearchIndex.ensure(db)
    while (!(yield* SessionSearchIndex.buildChunk(db)).done) {}
  })

  return { db, search, addSession, addMessages, addParts, buildIndex }
})

describe("SessionSearch", () => {
  it.effect("never exposes private system anchors or tool arguments in project memory", () =>
    Effect.gen(function* () {
      const { search, addSession, addMessages, addParts } = yield* setup
      yield* addSession({ id: "reader" })
      yield* addSession({ id: "source" })
      yield* addMessages("source", [
        SessionMessage.System.make({
          id: msg("system"),
          type: "system",
          text: "internal only",
          time: { created: DateTime.makeUnsafe(NOW) },
        }),
        SessionMessage.CompactionRunning.make({
          id: msg("partial"),
          type: "compaction",
          status: "running",
          reason: "auto",
          summary: "incomplete summary",
          time: { created: DateTime.makeUnsafe(NOW) },
        }),
        assistant("answer", []),
      ])
      yield* addParts("source", "answer", [
        toolPart("call_1", "shell", { command: "private command" }, "private output"),
        textPart("visible answer"),
      ])
      const request = { sessionID: ses("source"), caller: ses("reader"), full: true }
      expect(yield* search.read({ ...request, messageID: msg("system") }).pipe(Effect.flip)).toBeInstanceOf(
        SessionSearch.MessageNotFoundError,
      )
      const page = yield* search.read(request)
      expect(page.messages).toHaveLength(1)
      expect(page.messages[0]?.text).toBe("visible answer")
      expect(page.messages[0]?.calls).toBeUndefined()
      expect((yield* search.read({ ...request, caller: ses("source") })).messages).toEqual(page.messages)
    }),
  )

  it.effect("ranks cached vectors by model and removes them on changes and deletes", () =>
    Effect.gen(function* () {
      const { db, addSession, addMessages, addParts, buildIndex } = yield* setup
      yield* addSession({ id: "archive" })
      yield* addSession({ id: "outside", directory: "/outside" })
      yield* addMessages("archive", [
        assistant("answer", []),
        user("other", "Other topic"),
        user("lang", "Different model"),
      ])
      yield* addParts("archive", "answer", [
        toolPart("shell", "shell", {}, "hidden output"),
        textPart("Reset credentials"),
      ])
      yield* addMessages("outside", [user("private", "Private note")])
      yield* buildIndex
      const scope = yield* Effect.scope
      const seen: string[] = []
      const recall = SemanticMemory.create(db, scope, (sentences) => {
        seen.push(...sentences)
        return Effect.succeed(
          sentences.map((sentence) => ({
            model: sentence === "Different model" ? "fr:1" : "en:1",
            bytes: Buffer.from(sentence === "Other topic" ? [0, 100] : [100, 0]).toString("base64"),
          })),
        )
      })
      const query = () => recall("reader", "Lost password", sql`session_v2.directory = '/project'`, 5)
      expect((yield* query()).map((hit) => hit.source_id)).toEqual([msg("answer")])
      expect(seen.sort()).toEqual(["Different model", "Lost password", "Other topic", "Reset credentials"])
      seen.length = 0
      yield* query()
      expect(seen).toEqual(["Lost password"])
      yield* db
        .update(SessionPartTable)
        .set({ data: encodePart(textPart("Other topic")) })
        .where(eq(SessionPartTable.type, "text"))
        .run()
      expect(yield* query()).toEqual([])
      yield* db
        .delete(SessionTable)
        .where(eq(SessionTable.id, ses("archive")))
        .run()
      expect(yield* db.all(sql`SELECT source_id FROM arc_embedding`)).toEqual([])
    }),
  )

  it.effect("keeps split emoji valid for the native decoder and drains older batches", () =>
    Effect.gen(function* () {
      const { db, addSession, addMessages, buildIndex } = yield* setup
      yield* addSession({ id: "archive" })
      yield* addMessages(
        "archive",
        Array.from({ length: 19 }, (_, i) => user("note" + i, "a".repeat(383) + "📌" + "z".repeat(383))),
      )
      yield* buildIndex
      const scope = yield* Effect.scope
      const batches: string[][] = []
      const recall = SemanticMemory.create(db, scope, (sentences) => {
        batches.push(sentences)
        return Effect.succeed(sentences.map(() => null))
      })
      yield* recall("reader", "📌" + "b".repeat(383), sql`session_v2.directory = '/project'`, 5)
      yield* TestClock.adjust("1 second")
      expect(batches).toHaveLength(2)
      expect(batches.flat().every((text) => text.isWellFormed())).toBe(true)
      expect(yield* db.all(sql`SELECT source_id FROM arc_embedding`)).toHaveLength(19)
    }),
  )

  it.effect("fuses by message and preserves the exact order when semantic recall is unavailable", () =>
    Effect.sync(() => {
      const exact = { source_id: "one", session_id: "first" }
      const both = { source_id: "two", session_id: "second" }
      const paraphrase = { source_id: "three", session_id: "third", offset: 384 }
      expect(SemanticMemory.fuse([exact, both], [paraphrase, both])).toEqual([both, exact, paraphrase])
      expect(SemanticMemory.fuse([exact, both], [])).toEqual([exact, both])
    }),
  )

  it.effect("keeps the owner's archive while confining agent recall to the current project, workspace and folder", () =>
    Effect.gen(function* () {
      const { db, search, addSession, addMessages, buildIndex } = yield* setup
      const caller = ses("caller")
      yield* addSession({ id: "caller" })
      yield* addSession({ id: "peer" })
      yield* addSession({ id: "nested", directory: "/project/other" })
      yield* addSession({ id: "remote" })
      yield* addSession({ id: "other" })
      const project = Project.ID.make("prj_other")
      yield* db
        .insert(ProjectTable)
        .values({ id: project, worktree: AbsolutePath.make("/elsewhere"), sandboxes: [] })
        .run()
      yield* db
        .update(SessionTable)
        .set({ project_id: project })
        .where(eq(SessionTable.id, ses("other")))
        .run()
      yield* db
        .update(SessionTable)
        .set({ workspace_id: Workspace.ID.make("wrk_remote") })
        .where(eq(SessionTable.id, ses("remote")))
        .run()
      yield* db
        .update(SessionTable)
        .set({ time_archived: NOW, time_busy: NOW })
        .where(eq(SessionTable.id, ses("peer")))
        .run()
      for (const id of ["peer", "nested", "remote", "other", "caller"])
        yield* addMessages(id, [user(id, "cetacean notes")])
      yield* buildIndex
      expect((yield* search.search({ query: "cetacean" })).results).toHaveLength(5)
      expect((yield* search.search({ caller, query: "cetacean" })).results?.map((row) => row.sessionID)).toEqual([
        ses("peer"),
      ])
      expect((yield* search.search({ caller, active: true })).sessions).toEqual([])
      for (const id of ["nested", "remote", "other"]) {
        const sessionID = ses(id)
        expect((yield* search.search({ caller, sessionID })).sessions).toEqual([])
        expect((yield* search.search({ caller, sessionID, query: "cetacean" })).results).toEqual([])
        expect(yield* search.read({ caller, sessionID }).pipe(Effect.flip)).toBeInstanceOf(
          SessionSearch.SessionNotFoundError,
        )
      }
      const sessionID = ses("peer")
      yield* db.update(SessionTable).set({ time_archived: null }).where(eq(SessionTable.id, sessionID)).run()
      expect((yield* search.search({ caller, active: true })).sessions?.[0]?.sessionID).toBe(sessionID)
      expect((yield* search.read({ caller, sessionID })).messages[0]?.text).toBe("cetacean notes")
      yield* addMessages(
        "peer",
        [
          SessionMessage.LocationSwitched.make({
            id: msg("move"),
            type: "location-switched",
            location: { directory: AbsolutePath.make("/project") },
            time: { created: DateTime.makeUnsafe(NOW) },
          }),
          user("new", "ocean after move"),
        ],
        2,
      )
      expect((yield* search.search({ caller, query: "cetacean" })).results).toEqual([])
      expect((yield* search.read({ caller, sessionID })).messages.map((message) => message.text)).toEqual([
        "ocean after move",
      ])
      expect(yield* search.read({ caller, sessionID, messageID: msg("peer") }).pipe(Effect.flip)).toBeInstanceOf(
        SessionSearch.MessageNotFoundError,
      )
      expect((yield* search.read({ sessionID })).messages).toHaveLength(2)
      yield* db.delete(SessionTable).where(eq(SessionTable.id, sessionID)).run()
      expect((yield* search.search({ query: "ocean" })).results).toEqual([])
    }),
  )

  it.effect("fails with IndexUnavailableError when searching before the index exists, while listing still works", () =>
    Effect.gen(function* () {
      const { search, addSession } = yield* setup
      yield* addSession({ id: "a", title: "Alpha" })

      const listed = yield* search.search()
      expect(listed.sessions?.map((item) => item.sessionID)).toEqual([ses("a")])
      expect(listed.next).toBeNull()

      const failed = yield* search.search({ query: "alpha" }).pipe(Effect.flip)
      expect(failed._tag).toBe("SessionSearch.IndexUnavailableError")
    }),
  )

  it.effect(
    "ranks OR matches across titles and messages, caps 3 hits per session, and handles FTS syntax fallback",
    () =>
      Effect.gen(function* () {
        const { search, addSession, addMessages, buildIndex } = yield* setup
        yield* addSession({ id: "a", title: "Walrus migration plan" })
        yield* addSession({ id: "b", title: "General notes" })
        yield* addMessages("a", [
          user("a1", "first walrus note"),
          user("a2", "second walrus note"),
          user("a3", "third walrus note"),
          user("a4", "fourth walrus note"),
        ])
        yield* addMessages("b", [
          user("b1", "mentions GLM-5.3 and decodeMessageRow rows once"),
          assistant("b2", [textPart("only walrus here")]),
        ])
        yield* buildIndex

        const ranked = yield* search.search({ query: "walrus migration" })
        expect(ranked.results?.map((r) => r.sessionID)).toEqual([ses("a"), ses("b")])
        expect(ranked.results?.[0]?.matches.length).toBe(3)
        expect(ranked.results?.[0]?.matches[0]).toMatchObject({ type: "title" })
        expect(ranked.results?.[0]?.matches[0]?.messageID).toBeUndefined()

        // Explicit phrase & prefix syntax work.
        const phrase = yield* search.search({ query: '"walrus migration"' })
        expect(phrase.results?.map((r) => r.sessionID)).toEqual([ses("a")])
        const prefix = yield* search.search({ query: "migrat*" })
        expect(prefix.results?.map((r) => r.sessionID)).toEqual([ses("a")])

        // Broken FTS syntax falls back cleanly to plain OR instead of erroring.
        const fallback = yield* search.search({ query: 'GLM-5.3 OR "rows" NEAR(' })
        expect(fallback.results?.map((r) => r.sessionID)).toEqual([ses("b")])

        // Punctuation-only query returns empty without error.
        expect(yield* search.search({ query: "  --  " })).toEqual({ results: [] })
      }),
  )

  it.effect(
    "folds accents on query and centers snippets on accented and stemmed matches while preserving original text",
    () =>
      Effect.gen(function* () {
        const { search, addSession, addMessages, buildIndex } = yield* setup
        const padding = "filler word ".repeat(60)
        yield* addSession({ id: "a", title: "Hóa đơn tháng này" })
        yield* addMessages("a", [
          user("a1", `${padding}Check Łódź Straße and hóa đơn details here.`),
          user("a2", `${padding}The worker runs every evening automatically.`),
        ])
        yield* buildIndex

        const viet = yield* search.search({ query: "hoa don" })
        const msgMatch = viet.results?.[0]?.matches.find((m) => m.messageID === msg("a1"))
        expect(msgMatch?.snippet).toContain("hóa đơn")
        expect(msgMatch?.snippet.startsWith("…")).toBe(true)

        const german = yield* search.search({ query: "strasse" })
        expect(german.results?.[0]?.matches[0]?.snippet).toContain("Straße")

        // Query "running" matches "runs" via Porter stemmer and snippet centers on "runs".
        const stemmed = yield* search.search({ query: "running" })
        expect(stemmed.results?.[0]?.matches[0]?.messageID).toBe(msg("a2"))
        expect(stemmed.results?.[0]?.matches[0]?.snippet).toContain("runs every evening")
      }),
  )

  it.effect("filters by directory prefix, sessionID and subagents, and pages listings", () =>
    Effect.gen(function* () {
      const { search, addSession, addMessages, buildIndex } = yield* setup
      yield* addSession({
        id: "old",
        title: "Old narwhal",
        directory: "/work/app",
        created: NOW - 20 * DAY,
        updated: NOW - 15 * DAY,
      })
      yield* addSession({
        id: "sub",
        title: "Sub narwhal",
        directory: "/work/app/pkg",
        created: NOW - 3 * DAY,
        updated: NOW - 2 * DAY,
      })
      yield* addSession({
        id: "other",
        title: "Other narwhal",
        directory: "/work/app_2",
        created: NOW - DAY,
        updated: NOW - DAY,
      })
      yield* addSession({
        id: "child",
        title: "Child narwhal",
        directory: "/work/app",
        parentID: "sub",
        created: NOW - DAY,
        updated: NOW,
      })
      yield* addMessages("sub", [user("s1", "narwhal body", NOW - 2 * DAY)])
      yield* buildIndex

      // Listing excludes children by default and matches directory + subdirectory without matching app_2.
      const dirList = yield* search.search({ directory: "/work/app/" })
      expect(dirList.sessions?.map((s) => s.sessionID)).toEqual([ses("sub"), ses("old")])

      // Listing pagination works.
      const page1 = yield* search.search({ limit: 2, offset: 0 })
      expect(page1.sessions?.map((s) => s.sessionID)).toEqual([ses("other"), ses("sub")])
      expect(page1.next).toBe(2)
      const page2 = yield* search.search({ limit: 2, offset: 2 })
      expect(page2.sessions?.map((s) => s.sessionID)).toEqual([ses("old")])
      expect(page2.next).toBeNull()

      // Search includes subagent sessions by default; subagents: false hides them.
      const withChildren = yield* search.search({ query: "narwhal", directory: "/work/app" })
      expect(withChildren.results?.map((r) => r.sessionID).toSorted()).toEqual([ses("child"), ses("old"), ses("sub")])
      const noChildren = yield* search.search({ query: "narwhal", directory: "/work/app", subagents: false })
      expect(noChildren.results?.map((r) => r.sessionID).toSorted()).toEqual([ses("old"), ses("sub")])

      // sessionID restricts to one session (even a child).
      const scoped = yield* search.search({ query: "narwhal", sessionID: ses("child") })
      expect(scoped.results?.map((r) => r.sessionID)).toEqual([ses("child")])
    }),
  )

  it.effect("limits results to one project unless sessionID is set", () =>
    Effect.gen(function* () {
      const { db, search, addSession, buildIndex } = yield* setup
      const other = Project.ID.make("prj_other")
      yield* db
        .insert(ProjectTable)
        .values({ id: other, worktree: AbsolutePath.make("/other"), sandboxes: [] })
        .run()
        .pipe(Effect.orDie)
      yield* addSession({ id: "here", title: "Narwhal here" })
      yield* addSession({ id: "there", title: "Narwhal there", directory: "/other" })
      yield* db
        .update(SessionTable)
        .set({ project_id: other })
        .where(eq(SessionTable.id, ses("there")))
        .run()
        .pipe(Effect.orDie)
      yield* buildIndex

      const scoped = yield* search.search({ query: "narwhal", projectID: Project.ID.global })
      expect(scoped.results?.map((r) => r.sessionID)).toEqual([ses("here")])
      const listed = yield* search.search({ projectID: Project.ID.global })
      expect(listed.sessions?.map((s) => s.sessionID)).toEqual([ses("here")])
      const all = yield* search.search({ query: "narwhal" })
      expect(all.results?.map((r) => r.sessionID).toSorted()).toEqual([ses("here"), ses("there")])
      const direct = yield* search.search({ query: "narwhal", projectID: Project.ID.global, sessionID: ses("there") })
      expect(direct.results?.map((r) => r.sessionID)).toEqual([ses("there")])
    }),
  )

  it.effect(
    "reads windows around messageID, from start/end, across compactions, with cursors and tool detail toggle",
    () =>
      Effect.gen(function* () {
        const { search, addSession, addMessages, addParts } = yield* setup
        yield* addSession({ id: "a", title: "Deep session" })
        const compaction = SessionMessage.CompactionCompleted.make({
          id: msg("03"),
          type: "compaction",
          status: "completed",
          reason: "auto",
          summary: "Earlier summary before compaction",
          time: { created: DateTime.makeUnsafe(NOW - 4_000) },
        })
        const sys = SessionMessage.System.make({
          id: msg("04"),
          type: "system",
          text: "Internal system update",
          time: { created: DateTime.makeUnsafe(NOW - 3_000) },
        })
        const idle = SessionMessage.Idle.make({
          id: msg("05"),
          type: "idle",
          outcome: "succeeded",
          time: { created: DateTime.makeUnsafe(NOW - 2_000) },
        })
        yield* addMessages("a", [
          user("01", "before compaction prompt", NOW - 6_000),
          assistant("02", [textPart("before compaction answer")], NOW - 5_000),
          compaction,
          sys,
          idle,
          user("06", "after compaction prompt", NOW - 1_000),
          assistant("07", [], NOW),
        ])
        yield* addParts("a", "07", [
          toolPart("call_1", "read", { path: "src/foo.ts" }, "file body here"),
          toolPart("call_2", "shell", { command: "false" }, "exit code 1", true),
          textPart("answer from part row"),
        ])

        // Reading forward from the start includes pre-compaction messages and skips idle + system by default.
        const startPage = yield* search.read({ sessionID: ses("a"), direction: "after", limit: 2 })
        expect(startPage.session.title).toBe("Deep session")
        expect(startPage.messages.map((m) => m.messageID)).toEqual([msg("01"), msg("02")])
        expect(startPage.older).toBeUndefined()
        expect(startPage.newer).toBe(msg("02"))
        expect(Object.keys(startPage)).toEqual(["session", "newer", "messages"])

        // Passing a cursor back in the same direction never repeats a message.
        const nextPage = yield* search.read({ sessionID: ses("a"), messageID: msg("02"), direction: "after", limit: 2 })
        expect(nextPage.messages.map((m) => m.messageID)).toEqual([msg("03"), msg("06")])
        expect(nextPage.newer).toBe(msg("06"))

        // Around the compaction message, split evenly.
        const middle = yield* search.read({ sessionID: ses("a"), messageID: msg("03"), limit: 3 })
        expect(middle.messages.map((m) => m.messageID)).toEqual([msg("02"), msg("03"), msg("06")])
        expect(middle.older).toBe(msg("02"))
        expect(middle.newer).toBe(msg("06"))
        const earlier = yield* search.read({ sessionID: ses("a"), messageID: msg("02"), direction: "before" })
        expect(earlier.messages.map((m) => m.messageID)).toEqual([msg("01")])
        expect(earlier.older).toBeUndefined()

        // Default read (newest) shows compact one-line tool summaries and part text.
        const latest = yield* search.read({ sessionID: ses("a"), limit: 1 })
        expect(latest.messages).toHaveLength(1)
        expect(latest.messages[0]).toMatchObject({
          messageID: msg("07"),
          type: "assistant",
          text: "answer from part row",
          calls: ['read({"path":"src/foo.ts"})', 'shell({"command":"false"}) → error'],
        })
        expect(latest.older).toBe(msg("07"))
        expect(latest.newer).toBeUndefined()

        // Text comes back whole, and a limit over 50 is clamped instead of rejected.
        expect((yield* search.read({ sessionID: ses("a"), limit: 500 })).messages).toHaveLength(5)

        // full: true expands each tool call's input, output and error, and includes system messages.
        const detailed = yield* search.read({ sessionID: ses("a"), messageID: msg("07"), limit: 5, full: true })
        expect(detailed.messages.map((m) => m.messageID)).toEqual([msg("04"), msg("06"), msg("07")])
        expect(detailed.messages[2]?.calls).toEqual([
          { name: "read", status: "completed", input: '{"path":"src/foo.ts"}', output: "file body here" },
          { name: "shell", status: "error", input: '{"command":"false"}', error: "exit code 1" },
        ])

        // Missing session or message produces typed errors.
        const missingSession = yield* search.read({ sessionID: ses("missing") }).pipe(Effect.flip)
        expect(missingSession._tag).toBe("SessionSearch.SessionNotFoundError")
        const missingMessage = yield* search.read({ sessionID: ses("a"), messageID: msg("missing") }).pipe(Effect.flip)
        expect(missingMessage._tag).toBe("SessionSearch.MessageNotFoundError")
      }),
  )

  it.effect(
    "preserves snippet offsets across backticks, carets, ligatures, and emoji, and handles title-only hits",
    () =>
      Effect.gen(function* () {
        const { search, addSession, addMessages, buildIndex } = yield* setup
        const prefix = "log `code` ^2 😀 ß æ œ ".repeat(25)
        yield* addSession({ id: "title-only", title: "Zeppelin roadmap" })
        yield* addSession({ id: "mixed", title: "Mixed notes" })
        yield* addMessages("mixed", [user("m1", `${prefix}targetneedle after unicode prefix`)])
        yield* buildIndex

        const titleHit = yield* search.search({ query: "zeppelin" })
        expect(titleHit.results?.[0]?.matches).toHaveLength(1)
        expect(titleHit.results?.[0]?.matches[0]).toMatchObject({ type: "title", snippet: "Zeppelin roadmap" })

        const mixedHit = yield* search.search({ query: "targetneedle" })
        expect(mixedHit.results?.[0]?.matches[0]?.snippet).toContain("targetneedle after unicode prefix")

        expect(SessionSearchIndex.foldText("plain ASCII 123")).toBe("plain ASCII 123")
        expect(SessionSearchIndex.foldText("Łódź Straße æon œil þorn đĐ")).toBe("Lódź Strasse aeon oeil thorn dD")
      }),
  )

  it.effect("skips corrupt message rows when batch window decode falls back to per-row decoding", () =>
    Effect.gen(function* () {
      const { db, search, addSession, addMessages } = yield* setup
      yield* addSession({ id: "a", title: "Partial corrupt" })
      yield* addMessages("a", [user("01", "first valid"), user("02", "will corrupt"), user("03", "last valid")])
      yield* db
        .update(SessionMessageTable)
        .set({ data: { broken: true } as unknown as (typeof SessionMessageTable.$inferInsert)["data"] })
        .where(eq(SessionMessageTable.id, msg("02")))
        .run()
        .pipe(Effect.orDie)

      const page = yield* search.read({ sessionID: ses("a"), direction: "after", limit: 5 })
      expect(page.messages.map((m) => m.messageID)).toEqual([msg("01"), msg("03")])
    }),
  )
})
