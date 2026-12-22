export * as SemanticMemory from "./semantic-memory.js"

import { execFile } from "node:child_process"
import { release } from "node:os"
import { isAbsolute } from "node:path"
import { sql, type SQL } from "drizzle-orm"
import { Cause, Effect, Schema, type Scope } from "effect"
import type { Database } from "../database/database.js"

type Store = Database.Interface["db"]
type Hit = { source_id: string; session_id: string; offset?: number }
const Vector = Schema.Struct({ model: Schema.String, bytes: Schema.String })
const decode = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Array(Schema.NullOr(Vector))))
const Batch = 16
const Width = 384
const generation = "nl-1:" + release()

type Encoder = (sentences: string[]) => Effect.Effect<ReadonlyArray<typeof Vector.Type | null>, Error>

function native(): Encoder | undefined {
  const path = process.env.ARCCODE_EMBEDDER
  if (process.platform !== "darwin" || !path || !isAbsolute(path)) return
  return (sentences) => encode(path, sentences)
}

// Use stdin rather than exposing requests or chat history in process arguments.
function encode(path: string, sentences: string[]) {
  return Effect.tryPromise(async (signal) => {
    const payload = await new Promise<string>((resolve, reject) => {
      const child = execFile(path, [], { signal, env: {}, timeout: 3000, killSignal: "SIGKILL" }, (error, stdout) =>
        error ? reject(error) : resolve(stdout),
      )
      child.stdin?.on("error", reject).end(JSON.stringify(sentences))
    })
    const vectors = decode(payload)
    if (vectors.length !== sentences.length) throw new Error("Invalid ArcCode embedding count")
    return vectors
  })
}

const ensure = Effect.fnUntraced(function* (db: Store) {
  yield* db.run(
    sql.raw(
      "CREATE TABLE IF NOT EXISTS arc_embedding (source_id TEXT PRIMARY KEY REFERENCES session_message(id) ON DELETE CASCADE, generation TEXT NOT NULL, payload TEXT NOT NULL)",
    ),
  )
  // Both FTS layouts remove the old document on message or part edits.
  yield* db.run(
    sql.raw(
      "CREATE TRIGGER IF NOT EXISTS arc_embedding_invalidate AFTER DELETE ON session_search_document BEGIN DELETE FROM arc_embedding WHERE source_id = OLD.source_id; END",
    ),
  )
})

const body = sql.raw("coalesce(summary, user_text, assistant_text, '')")
const index = Effect.fnUntraced(function* (db: Store, embed: Encoder, filters: SQL, query?: string) {
  const pending = yield* db.all<Hit>(sql`
    SELECT d.source_id, d.session_id FROM session_search_document AS d
    JOIN session_v2 ON session_v2.id = d.session_id
    WHERE d.source_id <> d.session_id AND ${filters}
      AND NOT EXISTS (SELECT 1 FROM arc_embedding AS e WHERE e.source_id = d.source_id AND e.generation = ${generation})
    ORDER BY d.source_id DESC LIMIT ${Batch}`)
  if (!pending.length && !query) return { more: false }
  const sentences = query ? [query.slice(-Width).toWellFormed()] : []
  const documents = yield* Effect.forEach(pending, (row) =>
    Effect.gen(function* () {
      const [entry] = yield* db.all<{ text: string }>(
        sql`SELECT ${body} AS text FROM session_search_source WHERE source_id = ${row.source_id}`,
      )
      const text = entry?.text ?? ""
      const start = sentences.length
      // Bound the cost of pasted logs. Include the ending where decisions often appear.
      const offsets = Array.from({ length: Math.min(6, Math.ceil(text.length / Width)) }, (_, position) =>
        position === 5 ? Math.max(position * Width, text.length - Width) : position * Width,
      )
      for (const offset of offsets) sentences.push(text.slice(offset, offset + Width).toWellFormed())
      return { row, text, offsets, start }
    }),
  )
  const vectors = sentences.length ? yield* embed(sentences) : []
  // No write lock during inference. A concurrent edit or removal invalidates this snapshot.
  if (documents.length)
    yield* db.transaction(
      () =>
        Effect.forEach(
          documents,
          (doc) => {
            const payload = doc.offsets.flatMap((offset, position) => {
              const vector = vectors[doc.start + position]
              return vector ? [{ offset, ...vector }] : []
            })
            return db.run(sql`INSERT OR REPLACE INTO arc_embedding (source_id, generation, payload)
      SELECT d.source_id, ${generation}, ${JSON.stringify(payload)} FROM session_search_document AS d
      JOIN session_v2 ON session_v2.id = d.session_id
      WHERE d.source_id = ${doc.row.source_id} AND ${filters}
      AND coalesce((SELECT ${body} FROM session_search_source WHERE source_id = d.source_id), '') = ${doc.text}`)
          },
          { discard: true },
        ),
      { behavior: "immediate" },
    )
  return { more: pending.length === Batch, vector: query ? vectors[0] : undefined }
})

function cosine(left: Int8Array, right: Int8Array) {
  if (left.length !== right.length) return 0
  let dot = 0
  let normLeft = 0
  let normRight = 0
  for (let i = 0; i < left.length; i++) {
    dot += left[i] * right[i]
    normLeft += left[i] * left[i]
    normRight += right[i] * right[i]
  }
  return dot / Math.sqrt(normLeft * normRight)
}

const rank = Effect.fnUntraced(function* (db: Store, filters: SQL, vector: typeof Vector.Type, limit: number) {
  const query = new Int8Array(Buffer.from(vector.bytes, "base64"))
  // Sentence models have different similarity distributions. Do not mix languages or revisions.
  const english = vector.model.startsWith("en:")
  const floor = vector.model.split(":").length === 3 ? (english ? 0.48 : 0.62) : english ? 0.32 : 0.78
  const best: (Hit & { score: number })[] = []
  let after = ""
  while (true) {
    const rows = yield* db.all<Hit & { payload: string }>(sql`
      SELECT d.source_id, d.session_id, e.payload FROM arc_embedding AS e
      JOIN session_search_document AS d ON d.source_id = e.source_id
      JOIN session_v2 ON session_v2.id = d.session_id
      WHERE e.generation = ${generation} AND e.source_id > ${after} AND ${filters}
      ORDER BY e.source_id LIMIT 256`)
    for (const row of rows) {
      const segments = yield* Effect.try(() => decodeSegments(row.payload))
      let score = floor
      let offset = 0
      for (const segment of segments) {
        if (segment.model !== vector.model) continue
        const similarity = cosine(query, new Int8Array(Buffer.from(segment.bytes, "base64")))
        if (similarity > score) {
          score = similarity
          offset = segment.offset
        }
      }
      if (score > floor) best.push({ source_id: row.source_id, session_id: row.session_id, score, offset })
    }
    best.sort((left, right) => right.score - left.score)
    if (best.length > limit) best.length = limit
    if (rows.length < 256) return best
    after = rows[rows.length - 1].source_id
    yield* Effect.yieldNow
  }
})

const decodeSegments = Schema.decodeUnknownSync(
  Schema.fromJsonString(Schema.Array(Schema.Struct({ ...Vector.fields, offset: Schema.Number }))),
)

// Reciprocal rank fusion by message, before grouping into sessions, as in MemoryPilot.
export function fuse(exact: Hit[], semantic: Hit[]) {
  const combined = new Map<string, { hit: Hit; score: number }>()
  for (const lane of [exact, semantic]) {
    lane.forEach((hit, rank) => {
      const score = 1 / (61 + rank)
      const current = combined.get(hit.source_id)
      if (current) current.score += score
      else combined.set(hit.source_id, { hit, score })
    })
  }
  return [...combined.values()].sort((left, right) => right.score - left.score).map((entry) => entry.hit)
}

export function create(db: Store, scope: Scope.Scope, embed = native()) {
  const building = new Set<string>()
  return Effect.fnUntraced(function* (caller: string, query: string, filters: SQL, limit: number) {
    if (!embed) return []
    yield* ensure(db)
    const batch = yield* index(db, embed, filters, query)
    if (batch.more && !building.has(caller)) {
      building.add(caller)
      yield* Effect.gen(function* () {
        while (true) {
          yield* Effect.sleep("100 millis")
          if (!(yield* index(db, embed, filters)).more) return
        }
      }).pipe(
        Effect.catchCauseIf(
          (cause) => !Cause.hasInterrupts(cause),
          () => Effect.logWarning("ArcCode semantic indexing interrupted"),
        ),
        Effect.ensuring(Effect.sync(() => building.delete(caller))),
        Effect.forkIn(scope),
      )
    }
    if (!batch.vector) return []
    return yield* rank(db, filters, batch.vector, limit)
  })
}
