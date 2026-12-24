import path from "node:path"
import { expect } from "bun:test"
import { Context, Effect, Layer } from "effect"
import { Database } from "@opencode/core/database/database"
import { open } from "../src/database/native-store"
import { Model } from "@opencode/schema/model"
import { Provider } from "@opencode/schema/provider"
import { Session } from "@opencode/schema/session"
import { SessionMessage } from "@opencode/schema/session-message"
import { SessionStore } from "@opencode/core/session/store"
import { SessionDoorbell } from "@opencode/core/session/doorbell"
import { KV } from "@opencode/core/kv"
import { LeaderLease } from "@opencode/core/kv/lease"
import { LayerNode } from "@opencode/util/effect/layer-node"
import { tmpdirScoped } from "./fixture/tmpdir"
import { it } from "./lib/effect"

it.live("keeps file storage, lease ownership and rolled-back writes consistent across connections", () =>
  Effect.gen(function* () {
    const dir = yield* tmpdirScoped("server-storage-")
    const filename = path.join(dir.path, "storage.sqlite")
    const connect = Effect.gen(function* () {
      const replacement = Database.node.replace(Database.configured({ path: filename }))
      const services = yield* Layer.build(
        LayerNode.compile(LayerNode.group([Database.node, KV.node]), { replacements: [replacement] }),
      )
      const database = Context.get(services, Database.Service)
      const kv = Context.get(services, KV.Service)
      const lease = (owner: string) =>
        LeaderLease.make({ key: "lock", owner, ttl: 30 }).pipe(Effect.provideService(Database.Service, database))
      return { database, kv, lease }
    })
    const { database, kv, lease } = yield* connect
    const other = yield* connect
    expect(Boolean(database.storage && (yield* database.storage))).toBe(Boolean(open))
    yield* kv.set("a:1", { nested: [null, 2, false] })
    expect(yield* other.kv.get("a:1")).toEqual({ nested: [null, 2, false] })
    const rollback = yield* database.db
      .transaction(() =>
        Effect.gen(function* () {
          expect(database.storage && (yield* database.storage)).toBeUndefined()
          yield* kv.set("a:1", true)
          expect(yield* kv.get("a:1")).toBe(true)
          return yield* Effect.fail("rollback")
        }),
      )
      .pipe(Effect.flip)
    expect(rollback).toBe("rollback")
    expect(yield* kv.get("a:1")).toEqual({ nested: [null, 2, false] })
    yield* database.db.run("INSERT INTO kv VALUES ('a:0', '{', 0, 0)")
    expect(yield* kv.scan({ prefix: "a:", limit: 1 })).toEqual({ entries: [], next: "a:0" })
    expect(yield* kv.get("a:0", { onInvalid: false })).toBe(false)
    yield* other.kv.remove("a:1")
    expect(yield* kv.get("a:1")).toBeUndefined()
    const first = yield* lease("first")
    const second = yield* other.lease("second")
    expect(yield* first.claim(1)).toBe(true)
    yield* second.release
    expect(yield* second.claim(30)).toBe(false)
    expect(yield* second.claim(31)).toBe(true)
    yield* second.release
    expect(yield* first.claim(32)).toBe(true)
    yield* database.db.run("UPDATE kv SET value = '{' WHERE key = 'lock'")
    yield* first.release
    expect(yield* database.db.all("SELECT value FROM kv WHERE key = 'lock'")).toEqual([{ value: "{" }])
  }),
)

it.live("recovers execution claims without reviving dead jobs or reordering sessions", () =>
  Effect.gen(function* () {
    const dir = yield* tmpdirScoped("server-recovery-")
    const replacement = Database.node.replace(Database.configured({ path: path.join(dir.path, "storage.sqlite") }))
    const services = yield* Layer.build(
      LayerNode.compile(LayerNode.group([Database.node, SessionStore.node]), { replacements: [replacement] }),
    )
    const { db, storage } = Context.get(services, Database.Service)
    const sessions = Context.get(services, SessionStore.Service)
    const active = Session.ID.make("ses_active")
    const orphan = Session.ID.make("ses_orphan")
    const child = Session.ID.make("ses_child")
    const worker = Session.ID.make("ses_worker")
    yield* db.run(
      "INSERT INTO project(id, worktree, sandboxes, time_created, time_updated) VALUES ('global','/project','[]',1,1)",
    )
    yield* db.run(`INSERT INTO session_v2(id,project_id,parent_id,slug,directory,version,time_created,time_updated,doorbell,metadata)
      VALUES ('ses_active','global',NULL,'a','/project','test',1,2,1,NULL),
      ('ses_orphan','global','ses_missing','b','/project','test',1,2,1,NULL),
      ('ses_child','global','ses_orphan','c','/project','test',1,2,1,NULL),
      ('ses_worker','global','ses_active','d','/project','test',1,2,1,'{"agent":{"childID":"ses_worker","structured":false}}')`)
    yield* db.run(`INSERT INTO session_message(id,session_id,type,seq,time_created,time_updated,data) VALUES
      ('msg_one','ses_active','assistant',1,1,1,'{"agent":"build","model":{"providerID":"example","id":"test"},"content":[{"type":"text","text":"first"}],"time":{"created":1,"completed":2}}'),
      ('msg_two','ses_active','assistant',2,2,2,'{"agent":"build","model":{"providerID":"example","id":"test"},"content":[],"time":{"created":2}}'),
      ('msg_outside','ses_orphan','assistant',3,1,1,'{"agent":"build","model":{"providerID":"other","id":"other"},"content":[],"time":{"created":1,"completed":2}}')`)
    yield* db.run(`INSERT INTO session_part(message_id,session_id,ordinal,type,time_created,time_updated,data) VALUES
      ('msg_one','ses_active',1,'text',1,1,'{"type":"text","text":"middle"}'),
      ('msg_one','ses_active',0,'text',1,1,'{"type":"text","text":"start"}')`)
    yield* db.run("UPDATE session_v2 SET title = 'Été [1]' WHERE id = 'ses_active'")
    expect((yield* sessions.get(active))?.title).toBe("Été [1]")
    expect((yield* sessions.list({ search: "ét_ [%", parentID: null })).map((entry) => entry.id)).toEqual([active])
    const heads = yield* sessions.list({ limit: 2, order: "desc" })
    expect(heads.map((entry) => entry.id)).toEqual([worker, orphan])
    const older = yield* sessions.list({ order: "desc", anchor: { id: orphan, time: 2, direction: "next" } })
    expect(older.map((entry) => entry.id)).toEqual([child, active])
    expect(
      (yield* sessions.list({ order: "desc", anchor: { id: child, time: 2, direction: "previous" } })).map(
        (entry) => entry.id,
      ),
    ).toEqual([worker, orphan])
    const firstMessage = SessionMessage.ID.make("msg_one")
    const previous = (id: string) =>
      sessions.messages({
        sessionID: active,
        order: "asc",
        limit: 1,
        cursor: { direction: "previous", id: SessionMessage.ID.make(id) },
      })
    expect((yield* previous("msg_two")).map((message) => message.id)).toEqual([firstMessage])
    expect(yield* previous("msg_outside")).toEqual([])
    const loaded = yield* sessions.message(firstMessage)
    expect(loaded?.sessionID).toBe(active)
    if (loaded?.message.type !== "assistant") throw new Error("Missing assistant message")
    expect(loaded.message.content.map((part) => (part.type === "text" ? part.text : part.type))).toEqual([
      "start",
      "middle",
      "first",
    ])
    expect(yield* sessions.lastModel(active)).toEqual({
      providerID: Provider.ID.make("example"),
      id: Model.ID.make("test"),
    })
    expect((yield* sessions.lastAssistantAfter({ sessionID: active, afterSeq: 0 }))?.id).toBe(firstMessage)
    expect(yield* sessions.lastAssistantAfter({ sessionID: active, afterSeq: 1 })).toBeUndefined()
    expect(yield* sessions.turnFinalAssistantsAfter({ sessionID: active, afterSeq: 0 })).toEqual([])
    yield* db.run(`INSERT INTO job(notification_id,id,session_id,child_session_id,kind,status,recovery,time_created,time_updated)
      VALUES ('first','j1','ses_active','ses_orphan','agent','running','{}',1,1),
      ('second','j2','ses_active','ses_orphan','agent','completed','{}',1,1)`)
    yield* sessions.claim(active)
    expect(yield* sessions.countResume(active)).toBe(1)
    yield* sessions.claim(active)
    expect(yield* sessions.countResume(active)).toBe(2)
    expect(yield* sessions.countResume(Session.ID.make("ses_missing"))).toBeUndefined()
    expect(yield* sessions.listSuspended()).toEqual([active])
    const native = storage && (yield* storage)
    if (native) {
      expect((yield* native.run("ringing", { muted: false })).toSorted()).toEqual(
        (yield* SessionDoorbell.listRinging(db)).toSorted(),
      )
    }
    expect(yield* sessions.abandonSubtrees({ keep: new Set([child]) })).toEqual([orphan])
    expect(yield* db.all("SELECT id FROM job")).toEqual([{ id: "j2" }])
    expect(yield* SessionDoorbell.peek(db, child)).toBe(true)
    expect(yield* SessionDoorbell.peek(db, worker)).toBe(true)
    expect((yield* sessions.abandonSubtrees({ marker: "agent" })).toSorted()).toEqual([child, orphan, worker])
    expect(yield* sessions.listSuspended()).toEqual([active])
    yield* sessions.release(active)
    expect(yield* sessions.listSuspended()).toEqual([])
    expect(yield* SessionDoorbell.listRinging(db)).toEqual([active])
    expect(yield* db.all("SELECT DISTINCT time_updated, resume_attempts FROM session_v2")).toEqual([
      { time_updated: 2, resume_attempts: 0 },
    ])
  }),
)
