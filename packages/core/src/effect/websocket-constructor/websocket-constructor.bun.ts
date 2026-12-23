import { Layer } from "effect"
import { Socket } from "effect/socket"
import { ResponseSocket, type SocketConnection } from "../../session/runner/agent-policy.js"
import { constructorOptions, proxy } from "./options.js"

type BunWebSocketConstructor = new (
  url: string,
  options: Socket.WebSocketClientOptions & { readonly proxy?: string },
) => globalThis.WebSocket

// Keep trust on the runtime store so NODE_EXTRA_CA_CERTS remains additive.
export const layer = Layer.succeed(Socket.WebSocketConstructor, (url, input) => {
  const config = constructorOptions(input)
  const selectedProxy = proxy(url)
  if (ResponseSocket && !selectedProxy && !config.protocols && directResponses(new URL(url))) {
    return new ResponsesConnection(new ResponseSocket(), url, config.headers ?? {})
  }
  // oxlint-disable-next-line typescript-eslint/no-unsafe-type-assertion -- Bun extends the browser constructor with handshake and network options.
  const BunWebSocket = globalThis.WebSocket as unknown as BunWebSocketConstructor
  return new BunWebSocket(url, {
    headers: config.headers,
    protocols: config.protocols,
    ...(selectedProxy ? { proxy: selectedProxy } : {}),
  })
})

function directResponses(url: URL) {
  if (url.username || url.password || url.hash) return false
  if (url.protocol === "ws:" && url.hostname === "127.0.0.1" && url.port) return true
  if (process.env.NODE_EXTRA_CA_CERTS || process.env.SSL_CERT_FILE || process.env.SSL_CERT_DIR) return false
  return (
    (url.origin === "wss://chatgpt.com" && url.pathname === "/backend-api/codex/responses") ||
    (url.origin === "wss://api.openai.com" && url.pathname === "/v1/responses")
  )
}

// Keep Effect's session pool and its interruption semantics. Rust owns the
// handshake, TLS, flow of frames, ping/pong and socket shutdown.
class ResponsesConnection extends EventTarget implements Socket.WebSocketLike {
  readyState = 0

  constructor(
    private readonly wire: SocketConnection,
    url: string,
    headers: Readonly<Record<string, string>>,
  ) {
    super()
    void this.run(url, headers).catch(() => {
      if (this.readyState < 2) this.dispatchEvent(new Event("error"))
      this.finish(1006, "")
    })
  }

  private async run(url: string, headers: Readonly<Record<string, string>>) {
    await this.wire.connect(url, headers)
    if (this.readyState === 0) {
      this.readyState = 1
      this.dispatchEvent(new Event("open"))
    }
    while (true) {
      const event = await this.wire.read()
      if (event.code !== undefined) return this.finish(event.code, event.text)
      if (this.readyState === 1) this.dispatchEvent(new MessageEvent("message", { data: event.binary ?? event.text }))
    }
  }

  private finish(code: number, reason: string) {
    this.readyState = 3
    this.dispatchEvent(new CloseEvent("close", { code, reason }))
  }

  close(code = 1000, reason = "") {
    if (this.readyState >= 2) return
    this.readyState = 2
    this.wire.close(code, reason)
  }

  send(message: string | Uint8Array) {
    if (this.readyState !== 1) throw new Error("WebSocket not open")
    if (typeof message === "string") this.wire.sendText(message)
    else this.wire.sendBytes(message)
  }
}
