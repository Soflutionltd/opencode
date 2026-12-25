import path from "node:path"
import type { Settings, ConversationPreference } from "./arc-control.js"

export const standard = [
  { action: "read", effect: "allow" },
  { action: "edit", effect: "ask" },
  { action: "shell", effect: "ask" },
  { action: "external_directory", effect: "ask" },
  { action: "mcp", effect: "ask" },
  { action: "mcp.memorypilot.search_memory", effect: "allow" },
  { action: "mcp.memorypilot.add_memory", effect: "ask" },
] as const
const secret =
  /(?:^|[/\\])(?:\.env(?:\.[^/\\]+)?|\.npmrc|\.netrc|id_(?:rsa|ed25519|ecdsa)|credentials(?:\.json)?|[^/\\]+\.(?:p12|pfx|key|pem))$/i
const dangerous = /(?:^|[;&|\s])(?:sudo|rm|rmdir|mkfs|diskutil|git\s+(?:push|clean|reset)|curl|wget)(?:\s|$)/i

export function decision(
  root: string,
  global: Settings,
  local: Settings,
  action: string,
  resources: readonly string[],
  internal = false,
) {
  const key = action.toLowerCase()
  if (
    (!internal && (key === "mcp.opaque" || key.startsWith("mcp.mcphub."))) ||
    (key === "mcp.opaque" &&
      [...global.rules, ...local.rules].some((r) => r.action.startsWith("mcp") && r.effect !== "allow"))
  )
    return { effect: "deny", origin: "protected" } as const

  if (key.startsWith("mcp.memorypilot.") && (!global.memory || !local.memory))
    return { effect: "deny", origin: "protected" } as const
  if (
    ["read", "edit"].includes(key) &&
    resources.some((value) => secret.test(value) || path.resolve(value).startsWith(root + path.sep))
  )
    return { effect: "deny", origin: "protected" } as const

  const matches = (rules: Settings["rules"]) =>
    rules.filter(
      (r) =>
        (r.action === key || (r.action === "mcp" && key.startsWith("mcp."))) &&
        (!r.match || resources.some((value) => value.toLowerCase().includes(r.match.toLowerCase()))),
    )
  const personal = matches(global.rules)
  const project = matches(local.rules)
  for (const effect of ["deny", "ask", "allow"] as const) {
    if (effect === "ask" && key === "shell" && resources.some((value) => dangerous.test(value)))
      return { effect: "ask", origin: "sensitive" } as const
    if (personal.some((r) => r.effect === effect)) return { effect, origin: "global" }
    if (project.some((r) => r.effect === effect)) return { effect, origin: "project" }
  }
  if (key === "mcp.discovery") return { effect: "allow", origin: "builtin" } as const
  if (internal && key.startsWith("mcp.")) return { effect: undefined, origin: "engine" } as const
  return {
    effect: standard.find((r) => r.action === key)?.effect ?? (key.startsWith("mcp.") ? "ask" : undefined),
    origin: "builtin",
  }
}

export function review(
  preference: ConversationPreference | undefined,
  action: string,
  resources: readonly string[],
  rule: ReturnType<typeof decision>,
  base: "allow" | "ask" | "deny",
  mandatory: boolean,
) {
  const category = action.startsWith("mcp.") ? "mcp" : action
  const index = ["edit", "shell", "external_directory", "mcp"].indexOf(category)
  const custom = preference?.mode === "custom" && index >= 0 ? preference.rules[index] : undefined
  if (base === "deny" || rule.effect === "deny") return "deny"
  if (custom === "deny") return "reject"
  if (custom === "ask") return "confirm"
  if (base !== "ask" && rule.effect !== "ask") return "allow"
  // Full access answers every request. Only the denials above still block.
  if (preference?.mode === "full") return "delegate"
  if (mandatory || (rule.effect === "ask" && rule.origin !== "builtin")) return "ask"
  if (custom === "allow") return "delegate"
  if (
    preference?.mode === "review" &&
    action === "read" &&
    resources.length > 0 &&
    resources.every((file) => /^(README|LICENSE|CHANGELOG)(\.md|\.txt)?$/i.test(file))
  )
    return "delegate"
  if (preference?.mode === "review" && action === "mcp.discovery") return "delegate"
  return "ask"
}
