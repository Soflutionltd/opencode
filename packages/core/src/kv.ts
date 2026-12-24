export * as KV from "./kv.js"

import { and, asc, eq, gt, gte, lt, sql } from "drizzle-orm"
import { Context, Effect, Layer, Option, Schema } from "effect"
import { Database } from "./database/database.js"
import { makeGlobalNode } from "@opencode/util/effect/app-node"
import { KVTable } from "./kv/sql.js"

export type Value = Schema.Json

export interface Entry {
  readonly key: string
  readonly value: Value
}

export interface ScanOptions {
  readonly prefix: string
  readonly after?: string
  readonly limit?: number
}

export interface ScanResult {
  readonly entries: readonly Entry[]
  readonly next?: string
}

export interface Interface {
  readonly get: (key: string, options?: { onInvalid: Value }) => Effect.Effect<Value | undefined>
  readonly set: (key: string, value: Value) => Effect.Effect<void>
  readonly remove: (key: string) => Effect.Effect<void>
  readonly scan: (options: ScanOptions) => Effect.Effect<ScanResult>
}

export class Service extends Context.Service<Service, Interface>()("@opencode/KV") {}

/** Every entry under `prefix`, following `scan`'s pages in key order. */
export const scanAll = Effect.fn("KV.scanAll")(function* (kv: Interface, prefix: string, limit?: number) {
  const entries: Entry[] = []
  let after: string | undefined
  while (true) {
    const page = yield* kv.scan({ prefix, after, limit })
    entries.push(...page.entries)
    if (page.next === undefined) return entries
    after = page.next
  }
})

// Keep Drizzle's single JSON.parse, but isolate parse failures to the row being decoded.
const parse = Option.liftThrowable(KVTable.value.mapFromDriverValue)
const decoded = sql<string>`${KVTable.value}`.mapWith(parse)

const layer = Layer.effect(
  Service,
  Effect.gen(function* () {
    const { db, storage = Effect.succeed(undefined) } = yield* Database.Service
    return Service.of({
      get: Effect.fn("KV.get")(function* (key, options) {
        const native = yield* storage
        const row = native
          ? yield* native
              .run("get", { key })
              .pipe(Effect.map((raw) => (raw === null ? undefined : { value: parse(raw) })))
          : yield* db.select({ value: decoded }).from(KVTable).where(eq(KVTable.key, key)).get().pipe(Effect.orDie)
        if (!row) return
        if (Option.isSome(row.value)) return row.value.value
        yield* Effect.logWarning("Invalid JSON in KV entry", { key })
        return options?.onInvalid
      }),
      set: Effect.fn("KV.set")(function* (key, value) {
        const native = yield* storage
        if (native) {
          yield* native.run("set", { key, value: JSON.stringify(value), now: Date.now() })
          return
        }
        yield* db
          .insert(KVTable)
          .values({ key, value })
          .onConflictDoUpdate({ target: KVTable.key, set: { value, time_updated: Date.now() } })
          .run()
          .pipe(Effect.orDie)
      }),
      remove: Effect.fn("KV.remove")(function* (key) {
        const native = yield* storage
        if (native) {
          yield* native.run("remove", { key })
          return
        }
        yield* db.delete(KVTable).where(eq(KVTable.key, key)).run().pipe(Effect.orDie)
      }),
      scan: Effect.fn("KV.scan")(function* (options) {
        const limit = Number.isNaN(options.limit) ? 100 : Math.min(Math.max(Math.floor(options.limit ?? 100), 1), 1000)
        const native = yield* storage
        if (native) {
          const page = yield* native.run("scan", { prefix: options.prefix, after: options.after, limit })
          const entries: Entry[] = []
          for (const row of page.entries) {
            const value = parse(row.value)
            if (Option.isNone(value)) {
              yield* Effect.logWarning("Invalid JSON in KV entry", { key: row.key })
              continue
            }
            entries.push({ key: row.key, value: value.value })
          }
          return { ...page, entries }
        }
        const end = prefixEnd(options.prefix)
        const rows = yield* db
          .select({ key: KVTable.key, value: decoded })
          .from(KVTable)
          .where(
            and(
              options.prefix === "" ? undefined : gte(KVTable.key, options.prefix),
              end === undefined ? undefined : lt(KVTable.key, end),
              options.after === undefined ? undefined : gt(KVTable.key, options.after),
            ),
          )
          .orderBy(asc(KVTable.key))
          .limit(limit + 1)
          .all()
          .pipe(Effect.orDie)
        const entries: Entry[] = []
        for (const row of rows.slice(0, limit)) {
          if (Option.isNone(row.value)) {
            yield* Effect.logWarning("Invalid JSON in KV entry", { key: row.key })
            continue
          }
          entries.push({ key: row.key, value: row.value.value })
        }
        if (rows.length <= limit) return { entries }
        return { entries, next: rows[limit - 1].key }
      }),
    })
  }),
)

export function prefixEnd(prefix: string) {
  const points = Array.from(prefix)
  const index = points.findLastIndex((value) => value.codePointAt(0)! < 0x10ffff)
  if (index < 0) return undefined
  return `${points.slice(0, index).join("")}${String.fromCodePoint(points[index].codePointAt(0)! + 1)}`
}

export const node = makeGlobalNode({ service: Service, layer, deps: [Database.node] })
