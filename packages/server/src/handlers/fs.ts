import { Environment } from "@opencode/core/environment/index"
import { FileSystem } from "@opencode/core/filesystem"
import { FileWatch } from "@opencode/core/filesystem/file-watch"
import { Location } from "@opencode/core/location"
import { RelativePath } from "@opencode/core/schema"
import { FileNotFoundError, ServiceUnavailableError } from "@opencode/protocol/errors"
import { Effect, Option, Stream } from "effect"
import { type HttpServerRequest, HttpServerResponse } from "effect/http"
import { HttpApiBuilder } from "effect/http-api"
import path from "path"
import { Api } from "../api"
import { ContentHeaders } from "../content-headers"
import { response } from "../location"
import { transfer } from "../transfer"

export const FileSystemHandler = HttpApiBuilder.group(Api, "server.fs", (handlers) =>
  Effect.gen(function* () {
    const fileWatch = yield* FileWatch.Service
    return handlers
      .handleRaw("fs.read", (ctx) =>
        Effect.gen(function* () {
          const path = yield* decodeRequestPath(ctx.request.url)
          const fs = yield* FileSystem.Service
          const file = yield* fs.read({ path }).pipe(
            Effect.catchTags({
              "FileSystem.NotFoundError": (error) =>
                Effect.fail(new FileNotFoundError({ path: error.path, message: `File not found: ${error.path}` })),
              "FileSystem.UnavailableError": (error) => Effect.fail(serviceUnavailable(error)),
            }),
          )
          return serveFile(ctx.request, file, ContentHeaders.download({ path, mime: file.mime }))
        }),
      )
      .handle("fs.list", (ctx) =>
        response(
          Effect.gen(function* () {
            const fs = yield* FileSystem.Service
            return yield* fs.list(ctx.query).pipe(
              Effect.catchTags({
                "FileSystem.NotFoundError": (error) =>
                  Effect.fail(
                    new FileNotFoundError({ path: error.path, message: `Directory not found: ${error.path}` }),
                  ),
                "FileSystem.UnavailableError": (error) => Effect.fail(serviceUnavailable(error)),
              }),
            )
          }),
        ),
      )
      .handle("fs.find", (ctx) =>
        response(
          Effect.gen(function* () {
            const fs = yield* FileSystem.Service
            return yield* fs.find(ctx.query).pipe(Effect.mapError(serviceUnavailable))
          }),
        ),
      )
      .handle("fs.write", (ctx) =>
        response(
          Effect.gen(function* () {
            const fs = yield* FileSystem.Service
            return yield* fs
              .write({ path: ctx.query.path, data: ctx.payload })
              .pipe(Effect.mapError(serviceUnavailable))
          }),
        ),
      )
      .handle("fs.watch", (ctx) =>
        Effect.gen(function* () {
          const environment = yield* Environment.Service
          if (!environment.local)
            return yield* new ServiceUnavailableError({
              service: "filewatcher",
              message: "File watching is not available for this location",
            })
          const fs = yield* FileSystem.Service
          const location = yield* Location.Service
          // Same confinement as read: the file must exist inside the location.
          yield* fs.read({ path: RelativePath.make(ctx.payload.path) }).pipe(
            Effect.catchTags({
              "FileSystem.NotFoundError": (error) =>
                Effect.fail(new FileNotFoundError({ path: error.path, message: `File not found: ${error.path}` })),
              "FileSystem.UnavailableError": (error) => Effect.fail(serviceUnavailable(error)),
            }),
          )
          yield* fileWatch
            .watch({
              location: { directory: location.directory, workspaceID: location.workspaceID },
              file: path.resolve(location.directory, ctx.payload.path),
            })
            .pipe(
              Effect.mapError(
                (error) => new ServiceUnavailableError({ message: error.message, service: "filewatcher" }),
              ),
            )
        }),
      )
      .handle("fs.unwatch", (ctx) =>
        Effect.gen(function* () {
          const environment = yield* Environment.Service
          if (!environment.local) return
          const location = yield* Location.Service
          yield* fileWatch.unwatch({
            location: { directory: location.directory, workspaceID: location.workspaceID },
            file: path.resolve(location.directory, ctx.payload.path),
          })
        }),
      )
  }),
)

const serviceUnavailable = (error: FileSystem.UnavailableError) =>
  new ServiceUnavailableError({ message: error.message, service: "filesystem" })

function decodeRequestPath(url: string) {
  const raw = new URL(url, "http://localhost").pathname.slice(13)
  return Effect.try({
    try: () => RelativePath.make(decodeURIComponent(raw)),
    catch: () => new FileNotFoundError({ path: raw, message: `File not found: ${raw}` }),
  })
}

export function serveFile(
  request: HttpServerRequest.HttpServerRequest,
  file: FileSystem.File,
  content: ReturnType<typeof ContentHeaders.download>,
) {
  const etag = `W/"${file.size.toString(16)}-${Option.match(file.mtime, {
    onNone: () => "0",
    onSome: (mtime) => mtime.getTime().toString(16),
  })}"`
  const lastModified = Option.getOrUndefined(Option.map(file.mtime, (mtime) => mtime.toUTCString()))
  // Clients must revalidate after agent edits; private keeps shared proxies from caching ticketed/auth files,
  // and no-transform keeps compression from changing Content-Length.
  const validators = {
    "cache-control": "private, no-cache, no-transform",
    etag,
    ...(lastModified === undefined ? {} : { "last-modified": lastModified }),
  }
  const plan = transfer(request, "file", file.size, etag, lastModified)
  if (plan.status === 304) return HttpServerResponse.empty({ status: 304, headers: { ...validators, ...content } })
  if (plan.status === 416)
    return HttpServerResponse.empty({
      status: 416,
      headers: {
        "accept-ranges": "bytes",
        "cache-control": "private, no-store",
        "content-range": plan.content_range,
      },
    })

  const { offset, length } = plan
  return HttpServerResponse.stream(length === 0 ? Stream.empty : file.stream({ offset, bytesToRead: length }), {
    status: plan.status,
    contentLength: length,
    headers: {
      ...validators,
      ...content,
      "accept-ranges": "bytes",
      ...(plan.status === 206 ? { "content-range": plan.content_range } : {}),
    },
  })
}
