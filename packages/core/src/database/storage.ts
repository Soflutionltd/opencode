import type { Session } from "@opencode/schema/session"
import type { Space } from "@opencode/schema/space"
import { Effect, Semaphore } from "effect"
import type { SessionMessageTable, SessionPartTable } from "../session/sql.js"
import { open } from "./native-store.js"

interface Row {
  key: string
  value: string | null
  revision: number
}

export type StoredMessageRow = typeof SessionMessageTable.$inferSelect & {
  stored_parts?: Array<(typeof SessionPartTable.$inferSelect)["data"]>
}
type Selection =
  | { kind: "one"; id: StoredMessageRow["id"] }
  | {
      kind: "page"
      session: Session.ID
      cursor?: { id: StoredMessageRow["id"]; direction: "previous" | "next" }
      order?: "asc" | "desc"
      limit?: number
      filter?: StoredMessageRow["type"]
    }
  | { kind: "latest"; session: Session.ID; after?: number; before?: number }
  | { kind: "finals"; session: Session.ID; after?: number }

interface Operations {
  messages: [{ selection: Selection }, StoredMessageRow[]]
  lastModel: [{ session: Session.ID }, string | null]
  suspended: [Record<string, never>, Session.ID[]]
  ringing: [{ muted: boolean }, Session.ID[]]
  claimSession: [{ id: Session.ID; now: number }, null]
  releaseSession: [{ id: Session.ID }, null]
  countResume: [{ id: Session.ID }, number | null]
  abandon: [{ marker?: string; keep: Session.ID[] }, Session.ID[]]
  get: [{ key: string }, string | null]
  set: [{ key: string; value: string; now: number }, null]
  remove: [{ key: string }, null]
  scan: [
    { prefix: string; after?: string; limit: number },
    { entries: { key: string; value: string }[]; next?: string },
  ]
  claim: [{ key: string; owner: string; now: number; until: number }, boolean]
  release: [{ key: string; owner: string }, null]
  epoch: [{ id: string; reset: boolean }, string]
  write: [
    { changes: ReadonlyArray<Space.Change> },
    { written: (Row & { space: string })[]; heads: { space: string; revision: number }[] },
  ]
  purge: [{ space: string; limit: number }, null]
  sync: [{ epoch: string; requests: ReadonlyArray<{ space: string; cursor?: string }>; budget: number }, Space.Page[]]
  catchUp: [
    { epoch: string; space: string; cursor: string; budget: number },
    { covered: number; read: number; rows: Row[] | null },
  ]
}

export interface Storage {
  readonly run: <K extends keyof Operations>(op: K, input: Operations[K][0]) => Effect.Effect<Operations[K][1]>
}

export const connect = (filename: string) =>
  Effect.gen(function* () {
    const create = open
    if (!create) return
    const connection = yield* Effect.acquireRelease(
      Effect.sync(() => create(filename)),
      (store) => Effect.promise(() => store.close()),
    )
    // Keep requests in submission order, including across worker pool scheduling.
    const gate = yield* Semaphore.make(1)
    const storage: Storage = {
      run: (op, input) =>
        gate.withPermit(
          Effect.uninterruptible(
            Effect.promise(() => connection.query(JSON.stringify({ op, ...input }))).pipe(
              Effect.map((reply) => JSON.parse(reply)),
            ),
          ),
        ),
    }
    return storage
  })
