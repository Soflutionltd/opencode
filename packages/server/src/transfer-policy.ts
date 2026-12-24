import { ByteRange } from "./range"

interface Request {
  kind: "file" | "blob" | "media"
  size: number
  etag: string
  modified?: number
  ifNoneMatch?: string
  ifModifiedSince?: number
  range?: string
  ifRange?: string
  ifRangeDate?: number
}

type Plan =
  | { status: 304 }
  | { status: 416; content_range: string }
  | { status: 200; offset: number; length: number }
  | { status: 206; offset: number; length: number; content_range: string }

// Portable counterpart of arccode-server's transfer policy.
export function plan(input: Request): Plan {
  const unchanged =
    input.ifNoneMatch !== undefined
      ? input.ifNoneMatch.split(",").some((tag) => tag.trim() === "*" || stripWeak(tag) === stripWeak(input.etag))
      : input.kind === "file" &&
        input.modified !== undefined &&
        input.ifModifiedSince !== undefined &&
        input.modified <= input.ifModifiedSince
  if (unchanged) return { status: 304 }
  const range =
    input.kind !== "media" && input.range !== undefined && matchesIfRange(input)
      ? ByteRange.parse(input.range, input.size)
      : undefined
  if (range === "unsatisfiable") return { status: 416, content_range: `bytes */${input.size}` }
  if (!range) return { status: 200, offset: 0, length: input.size }
  return {
    status: 206,
    offset: range.start,
    length: range.end - range.start + 1,
    content_range: `bytes ${range.start}-${range.end}/${input.size}`,
  }
}

function matchesIfRange(input: Request) {
  if (input.ifRange === undefined) return true
  if (input.kind === "blob") return input.ifRange.trim() === input.etag
  if (/^\s*(w\/)?"/i.test(input.ifRange)) return stripWeak(input.ifRange) === stripWeak(input.etag)
  return input.modified !== undefined && input.ifRangeDate === input.modified
}

function stripWeak(etag: string) {
  return etag.trim().replace(/^w\//i, "")
}
