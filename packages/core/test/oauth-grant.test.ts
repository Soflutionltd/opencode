import { expect, test } from "bun:test"
import { postGrant, type Grant } from "@opencode/core/oauth/grant"

function grant(signal: AbortSignal): Grant {
  return {
    method: "POST",
    headers: { "Content-Type": "application/x-www-form-urlencoded", "User-Agent": "fixture/1" },
    body: "grant_type=refresh_token&refresh_token=fixture%2Btest",
    signal,
  }
}

test("a grant sends the encoded form only once and preserves the provider's error response", async () => {
  const calls: string[] = []
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      calls.push(
        request.method,
        request.headers.get("content-type") ?? "",
        request.headers.get("user-agent") ?? "",
        await request.text(),
      )
      return Response.json({ error: "invalid_grant" }, { status: 400 })
    },
  })
  try {
    const input = grant(new AbortController().signal)
    const reply = await postGrant(new URL("/token", server.url).href, input)
    expect(reply.status).toBe(400)
    expect(await reply.json()).toEqual({ error: "invalid_grant" })
    expect(calls).toEqual(["POST", input.headers["Content-Type"], "fixture/1", input.body])
  } finally {
    await server.stop(true)
  }
})

test("a redirect cannot forward a grant to another endpoint", async () => {
  const paths: string[] = []
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch(request) {
      const path = new URL(request.url).pathname
      paths.push(path)
      return path === "/token"
        ? new Response(null, { status: 307, headers: { location: "/next" } })
        : new Response(null)
    },
  })
  try {
    const reply = await postGrant(new URL("/token", server.url).href, grant(new AbortController().signal))
    expect(reply.status).toBe(307)
    expect(paths).toEqual(["/token"])
  } finally {
    await server.stop(true)
  }
})

test("aborting after the server receives a grant never resubmits it", async () => {
  const controller = new AbortController()
  let calls = 0
  const server = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    fetch() {
      calls++
      controller.abort()
      return new Response(null, { status: 204 })
    },
  })
  try {
    await expect(postGrant(new URL("/token", server.url).href, grant(controller.signal))).rejects.toThrow()
    expect(calls).toBe(1)
  } finally {
    await server.stop(true)
  }
})
