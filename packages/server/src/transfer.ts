import type { HttpServerRequest } from "effect/http"
import { plan } from "./transfer-policy"

export function transfer(
  request: HttpServerRequest.HttpServerRequest,
  kind: "file" | "blob" | "media",
  size: number,
  etag: string,
  lastModified?: string,
) {
  const headers = request.headers
  const ifRange = headers["if-range"]
  const since = headers["if-modified-since"]
  const modified = lastModified === undefined ? undefined : Date.parse(lastModified)
  return plan({
    kind,
    size,
    etag,
    modified,
    ifNoneMatch: headers["if-none-match"],
    ifModifiedSince: modified === undefined || since === undefined ? undefined : Date.parse(since),
    range: kind === "file" && request.method !== "GET" ? undefined : headers.range,
    ifRange,
    ifRangeDate: modified === undefined || ifRange === undefined ? undefined : Date.parse(ifRange),
  })
}
