import { GrantRequest } from "../session/runner/agent-policy.js"

export interface Grant {
  readonly method: "POST"
  readonly headers: { "Content-Type": string; "User-Agent": string }
  readonly body: string
  readonly signal: AbortSignal
}

// Select once before transmission. Retrying an interrupted grant on a second
// transport could consume a rotating refresh token twice.
export async function postGrant(url: string, init: Grant) {
  const endpoint = new URL(url)
  const loopback = endpoint.protocol === "http:" && endpoint.hostname === "127.0.0.1" && endpoint.port !== ""
  if (
    !GrantRequest ||
    (!loopback &&
      (endpoint.origin !== "https://auth.openai.com" ||
        process.env.NODE_EXTRA_CA_CERTS ||
        process.env.SSL_CERT_FILE ||
        process.env.SSL_CERT_DIR))
  )
    return fetch(url, { ...init, redirect: "manual" })

  init.signal.throwIfAborted()
  const request = new GrantRequest()
  const cancel = () => request.cancel()
  init.signal.addEventListener("abort", cancel, { once: true })
  try {
    const reply = await request.post(url, init.headers["User-Agent"], init.headers["Content-Type"], init.body)
    init.signal.throwIfAborted()
    return new Response([204, 205, 304].includes(reply.status) ? null : reply.body, { status: reply.status })
  } finally {
    init.signal.removeEventListener("abort", cancel)
  }
}
