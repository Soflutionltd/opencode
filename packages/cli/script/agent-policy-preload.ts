import { agentPolicy } from "./agent-policy"

// Run the core runner suites through the very same binding used in the Mac bundle.
const binary = process.env.ARCCODE_AGENT_BINARY
if (!binary) throw new Error("Set ARCCODE_AGENT_BINARY to the absolute path of the compiled .node module")
Bun.plugin(agentPolicy(binary))
const policy = await import("../../core/src/session/runner/agent-policy.js")
const binding = require(binary)
const extension = await import("../../core/src/plugin/native-extension.js")
if (typeof binding.ExtensionWorker?.start !== "function" || typeof extension.start !== "function")
  throw new Error("Missing isolated extension worker")
const control = await import("../../core/src/runtime-control.js")
for (const name of ["RunState", "ApprovalIndex", "PluginPlan"] as const) {
  if (typeof binding[name] !== "function" || control[name] !== binding[name])
    throw new Error("Missing native runtime control binding: " + name)
}
const storage = await import("../../core/src/database/native-store.js")
if (typeof storage.open !== "function" || typeof binding.ServerStorage !== "function")
  throw new Error("Missing native server storage")
const { Zstd } = await import("../../core/src/codemode/zstd.bun.js")
if (
  typeof Zstd.compress !== "function" ||
  typeof Zstd.decompress !== "function" ||
  Zstd.compress !== binding.compressSnapshot ||
  Zstd.decompress !== binding.decompressSnapshot
)
  throw new Error("Missing native snapshot codec")
for (const name of [
  "ResponseStream",
  "ResponseSocket",
  "GrantRequest",
  "MessageFrames",
  "readLocal",
  "AccountCycle",
  "ToolBatch",
  "completeTools",
  "nativeBounds",
  "socketTimeout",
  "nativeNotRun",
  "NativeReconnect",
  "StepPolicy",
  "settle",
  "DrainPolicy",
  "inboxReach",
  "nativePlan",
] as const) {
  if (typeof binding[name] !== "function" || policy[name] !== binding[name])
    throw new Error("Missing native agent binding: " + name)
}
