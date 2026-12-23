import { expect, test } from "bun:test"
import { createServer } from "node:http"
import { once } from "node:events"
import { responsesFetch } from "@opencode/core/effect/responses-fetch"

const send = responsesFetch ?? fetch

test("Responses reports an unsent connection refusal to the retry policy", async () => {
  const server = Bun.serve({ hostname: "127.0.0.1", port: 0, fetch: () => new Response() })
  const url = new URL("/v1/responses", server.url)
  await server.stop(true)
  await expect(send(url, { method: "POST", body: "{}" })).rejects.toMatchObject({ code: "ECONNREFUSED" })
})

test("Responses never resends a POST when the response body is interrupted", async () => {
  let requests = 0
  const cut = Promise.withResolvers<void>()
  const server = createServer(async (_, response) => {
    requests++
    response.writeHead(200, { "content-type": "text/event-stream", "content-length": 100 })
    response.write("partial")
    await cut.promise
    response.destroy()
  })
  server.listen(0, "127.0.0.1")
  try {
    await once(server, "listening")
    const address = server.address()
    if (!address || typeof address === "string") throw new Error("Missing port")
    const response = await send(`http://127.0.0.1:${address.port}/v1/responses`, { method: "POST", body: "{}" })
    const reader = response.body?.getReader()
    if (!reader) throw new Error("Missing stream")
    expect((await reader.read()).done).toBe(false)
    cut.resolve()
    await expect(reader.read()).rejects.toThrow()
    expect(requests).toBe(1)
  } finally {
    cut.resolve()
    server.closeAllConnections()
    server.close()
  }
})

test("Responses preserves opaque input bytes, status, headers and streams without replay", async () => {
  const calls: number[][] = []
  const finish = Promise.withResolvers<void>()
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      calls.push(Array.from(new Uint8Array(await request.arrayBuffer())))
      return new Response(
        new ReadableStream({
          async start(controller) {
            controller.enqueue(new TextEncoder().encode("first"))
            await finish.promise
            controller.enqueue(new TextEncoder().encode("second"))
            controller.close()
          },
        }),
        { status: 201, headers: { "x-request-id": "fixture", "content-type": "text/event-stream" } },
      )
    },
  })
  try {
    const reply = await send(new URL("/v1/responses", server.url), {
      method: "POST",
      body: new Uint8Array([0, 255, 1, 128]),
    })
    expect(reply.status).toBe(201)
    expect(reply.headers.get("x-request-id")).toBe("fixture")
    const reader = reply.body?.getReader()
    if (!reader) throw new Error("Missing stream")
    const first = await reader.read()
    expect(new TextDecoder().decode(first.value)).toBe("first")
    finish.resolve()
    expect(new TextDecoder().decode((await reader.read()).value)).toBe("second")
    expect((await reader.read()).done).toBe(true)
    expect(calls).toEqual([[0, 255, 1, 128]])
  } finally {
    finish.resolve()
    await server.stop(true)
  }
})

test("Responses aborts a pending stream read after the first chunk", async () => {
  const signal = new AbortController()
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch() {
      return new Response(
        new ReadableStream({
          start(controller) {
            controller.enqueue(new TextEncoder().encode("start"))
          },
        }),
        { headers: { "content-type": "text/event-stream" } },
      )
    },
  })
  try {
    const response = await send(new URL("/v1/responses", server.url), {
      method: "POST",
      body: "{}",
      signal: signal.signal,
    })
    const reader = response.body?.getReader()
    if (!reader) throw new Error("Missing stream")
    expect((await reader.read()).done).toBe(false)
    const pending = reader.read()
    signal.abort()
    await expect(pending).rejects.toThrow()
  } finally {
    await server.stop(true)
  }
})
