import type { BunPlugin } from "bun"

// A literal require lets Bun embed the matching Node-API binary, including
// when the desktop stages the CLI outside the application bundle.
export function agentPolicy(binary: string, onLoad?: (component: "scheduler" | "snapshots") => void): BunPlugin {
  return {
    name: "arccode-agent",
    setup(build) {
      build.onLoad({ filter: /[/\\]session[/\\]runner[/\\]agent-policy\.ts$/ }, () => {
        onLoad?.("scheduler")
        return {
          contents: `const policy = require(${JSON.stringify(binary)})
          export const ResponseStream = policy.ResponseStream
          export const ResponseSocket = policy.ResponseSocket
          export const GrantRequest = policy.GrantRequest
          export const MessageFrames = policy.MessageFrames
          export const readLocal = policy.readLocal
          export const AccountCycle = policy.AccountCycle
          export const ToolBatch = policy.ToolBatch
          export const completeTools = policy.completeTools
          export const nativeBounds = policy.nativeBounds
          export const socketTimeout = policy.socketTimeout
          export const nativeNotRun = policy.nativeNotRun
          export const NativeReconnect = policy.NativeReconnect
          export const DrainPolicy = policy.DrainPolicy
          export const inboxReach = policy.inboxReach
          export const nativePlan = policy.nativePlan
          export const StepPolicy = policy.StepPolicy
          export const settle = policy.settle`,
          loader: "js",
        }
      })
      build.onLoad({ filter: /[/\\]codemode[/\\]zstd\.bun\.ts$/ }, () => {
        onLoad?.("snapshots")
        return {
          contents: `const codec = require(${JSON.stringify(binary)})
          export const compress = codec.compressSnapshot
          export const decompress = codec.decompressSnapshot
          export const Zstd = { compress, decompress }`,
          loader: "js",
        }
      })
    },
  }
}
