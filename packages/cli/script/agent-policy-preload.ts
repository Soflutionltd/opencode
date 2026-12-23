import { agentPolicy } from "./agent-policy"

// Run the core runner suites through the very same binding used in the Mac bundle.
const binary = process.env.ARCCODE_AGENT_BINARY
if (!binary) throw new Error("Set ARCCODE_AGENT_BINARY to the absolute path of the compiled .node module")
Bun.plugin(agentPolicy(binary))
const policy = await import("../../core/src/session/runner/agent-policy.js")
if (policy.StepPolicy !== require(binary).StepPolicy) throw new Error("Native agent policy was not loaded")
