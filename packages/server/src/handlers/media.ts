import { BlobStore } from "@opencode/core/blob-store"
import { Database } from "@opencode/core/database/database"
import { SessionBlob } from "@opencode/core/session/blob"
import { FileNotFoundError } from "@opencode/protocol/errors"
import { Effect } from "effect"
import { type HttpServerRequest, HttpServerResponse } from "effect/http"
import { ContentHeaders } from "../content-headers"
import { transfer } from "../transfer"

const INLINE_IMAGE_MIMES = new Set(["image/png", "image/jpeg", "image/gif", "image/webp"])
const CACHE_CONTROL = "private, max-age=31536000, immutable"

/** `media.get` in the `server.experimental` group; serves only blobs a message or inbox item still references. */
export const makeMediaGet = Effect.gen(function* () {
  const { db } = yield* Database.Service
  return (hash: string, request: HttpServerRequest.HttpServerRequest) =>
    Effect.gen(function* () {
      const path = `/api/experimental/media/${hash}`
      const blob = yield* SessionBlob.read(db, BlobStore.Hash.make(hash))
      if (!blob) return yield* new FileNotFoundError({ path, message: `Media blob not found: ${hash}` })
      const etag = `"${hash}"`
      const inline = INLINE_IMAGE_MIMES.has(blob.mime)
      const headers = {
        "cache-control": CACHE_CONTROL,
        etag,
        "content-disposition": ContentHeaders.disposition(""),
        "content-security-policy": ContentHeaders.CONTENT_SECURITY_POLICY,
        "referrer-policy": "no-referrer",
        "x-content-type-options": "nosniff",
      }
      if (transfer(request, "media", blob.data.byteLength, etag).status === 304)
        return HttpServerResponse.empty({ status: 304, headers })
      return HttpServerResponse.uint8Array(blob.data, {
        status: 200,
        contentType: inline ? blob.mime : "application/octet-stream",
        headers,
      })
    })
})
