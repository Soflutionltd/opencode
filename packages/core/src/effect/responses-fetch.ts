import type { Fetch } from "@opencode/util/effect/app-node-platform"
import { ResponseStream } from "../session/runner/agent-policy.js"

// Keep custom transports, client certificates, proxies and streamed uploads
// on the host. Once a request has been sent only the session may retry it.
function direct(url: URL) {
  if (url.username || url.password || url.hash) return false
  if (url.hostname === "127.0.0.1" && url.protocol === "http:" && url.port && url.pathname === "/v1/responses")
    return true
  if (
    process.env.NODE_EXTRA_CA_CERTS ||
    process.env.SSL_CERT_FILE ||
    process.env.SSL_CERT_DIR ||
    process.env.HTTPS_PROXY ||
    process.env.https_proxy ||
    process.env.ALL_PROXY ||
    process.env.all_proxy
  )
    return false
  return (
    (url.origin === "https://api.openai.com" && url.pathname === "/v1/responses") ||
    (url.origin === "https://chatgpt.com" && url.pathname === "/backend-api/codex/responses")
  )
}

export const responsesFetch: Fetch | undefined = ResponseStream ? send : undefined

async function send(input: Request | string | URL, init?: RequestInit): Promise<Response> {
  if (
    !ResponseStream ||
    input instanceof Request ||
    init?.method !== "POST" ||
    !(typeof init.body === "string" || init.body instanceof Uint8Array) ||
    !direct(new URL(input)) ||
    "tls" in init ||
    "dispatcher" in init ||
    "proxy" in init
  )
    return fetch(input, init)
  const signal = init.signal
  signal?.throwIfAborted()
  const transport = new ResponseStream()
  const abort = () => transport.cancel()
  signal?.addEventListener("abort", abort, { once: true })
  const release = () => {
    signal?.removeEventListener("abort", abort)
    transport.cancel()
  }
  try {
    const headers = Object.fromEntries(new Headers(init.headers))
    const reply = await transport.post(input.toString(), headers, Buffer.from(init.body))
    signal?.throwIfAborted()
    if ([204, 205, 304].includes(reply.status)) {
      release()
      return new Response(null, reply)
    }
    const body = new ReadableStream<Uint8Array>({
      async pull(controller) {
        try {
          const chunk = await transport.chunk()
          signal?.throwIfAborted()
          if (chunk !== null) return controller.enqueue(chunk)
          controller.close()
          release()
        } catch (error) {
          release()
          controller.error(error)
        }
      },
      cancel: release,
    })
    return new Response(body, reply)
  } catch (error) {
    release()
    signal?.throwIfAborted()
    if (
      error instanceof Error &&
      /^(ECONNREFUSED|ENETUNREACH|EHOSTUNREACH|ENETDOWN|ENOTFOUND|EAI_AGAIN)$/.test(error.message)
    )
      throw Object.assign(new Error("Responses connection failed"), { code: error.message })
    throw error
  }
}
