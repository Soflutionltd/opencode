import type { BunPlugin } from "bun"

// A literal require lets Bun embed the matching Node-API binary, including
// when the desktop stages the CLI outside the application bundle.
export function agentPolicy(
  binary: string,
  onLoad?: (
    component: "scheduler" | "snapshots" | "permissions" | "storage" | "transfer" | "control" | "extension",
  ) => void,
): BunPlugin {
  return {
    name: "arccode-agent",
    setup(build) {
      build.onLoad({ filter: /[/\\]plugin[/\\]native-extension\.ts$/ }, () => {
        onLoad?.("extension")
        return {
          contents: `const { ExtensionWorker } = require(${JSON.stringify(binary)})
          export const start = () => ExtensionWorker.start()`,
          loader: "js",
        }
      })
      build.onLoad({ filter: /[/\\]core[/\\]src[/\\]runtime-control\.ts$/ }, () => {
        onLoad?.("control")
        return {
          contents: `const { RunState, ApprovalIndex, PluginPlan } = require(${JSON.stringify(binary)})
          export { RunState, ApprovalIndex, PluginPlan }`,
          loader: "js",
        }
      })
      build.onLoad({ filter: /[/\\]server[/\\]src[/\\]transfer-policy\.ts$/ }, () => {
        onLoad?.("transfer")
        return {
          contents: `const { planTransfer } = require(${JSON.stringify(binary)})
          export const plan = (input) => JSON.parse(planTransfer(JSON.stringify(input)))`,
          loader: "js",
        }
      })
      build.onLoad({ filter: /[/\\]database[/\\]native-store\.ts$/ }, () => {
        onLoad?.("storage")
        return {
          contents: `const { ServerStorage } = require(${JSON.stringify(binary)})
          export const open = (path) => new ServerStorage(path)`,
          loader: "js",
        }
      })
      build.onLoad({ filter: /[/\\]util[/\\]src[/\\]arc-decision\.ts$/ }, () => {
        onLoad?.("permissions")
        return {
          contents: `const policy = require(${JSON.stringify(binary)})
          export const standard = JSON.parse(policy.defaultPermissions())
          export function decision(root, global, local, action, resources, internal = false) {
            const rules = JSON.stringify([global.rules, local.rules])
            const memory = global.memory && local.memory
            return JSON.parse(policy.localDecision(root, rules, memory, action, resources, internal))
          }
          export function review(preference, action, resources, rule, base, mandatory) {
            return policy.reviewAction(JSON.stringify({
              mode: preference?.mode, rules: preference?.rules, action, resources, base, mandatory,
              effect: rule.effect, origin: rule.origin
            }))
          }`,
          loader: "js",
        }
      })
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
