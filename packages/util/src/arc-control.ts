export * as ArcControl from "./arc-control.js"

import { createHash, randomUUID } from "node:crypto"
import { mkdir, writeFile, readFile, rename, realpath, appendFile, stat } from "node:fs/promises"
import { homedir } from "node:os"
import path from "node:path"
import { Schema } from "effect"

const EffectName = Schema.Literals(["ask", "deny", "allow"])
const Rule = Schema.Struct({ action: Schema.String, effect: EffectName, match: Schema.String })
const Item = Schema.Struct({
  kind: Schema.Literals(["mcp", "skill", "plugin"]),
  name: Schema.String,
  source: Schema.String,
  disabled: Schema.Boolean,
  access: Schema.optional(Schema.Literals(["open", "oauth"])),
})
export const Settings = Schema.Struct({
  items: Schema.Array(Item),
  rules: Schema.Array(Rule),
  instructions: Schema.String,
  memory: Schema.Boolean,
  preferences: Schema.String,
})
export type Settings = typeof Settings.Type
export const empty: Settings = { items: [], rules: [], instructions: "", memory: true, preferences: "" }
const decode = Schema.decodeUnknownSync(Schema.fromJsonString(Settings))

export function enabled(channel: string) {
  return process.platform === "darwin" && (channel === "arccode" || channel === "arccode-internal")
}

export async function paths(directory: string, internal: boolean) {
  const root = path.join(homedir(), "Library/Application Support/ArcCode", internal ? "internal" : "assistant")
  const canonical =
    directory &&
    (await realpath(directory).catch((error: NodeJS.ErrnoException) => {
      if (error.code === "ENOENT") return path.resolve(directory)
      throw error
    }))
  const key = createHash("sha256").update(canonical).digest("hex")
  return { root, project: canonical ? path.join(root, "folders", key) : root, key }
}
export async function read(dir: string): Promise<Settings> {
  try {
    return decode(await readFile(path.join(dir, "settings.json"), "utf8"))
  } catch (error) {
    if (error instanceof Error && "code" in error && error.code === "ENOENT") return empty
    throw error
  }
}
export async function write(dir: string, file: string, value: string) {
  await mkdir(dir, { recursive: true, mode: 0o700 })
  const temp = path.join(dir, randomUUID())
  await writeFile(temp, value, { mode: 0o600, flag: "wx" })
  await rename(temp, path.join(dir, file))
}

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

export function target(action: string, metadata: unknown) {
  if (
    metadata &&
    typeof metadata === "object" &&
    "arcMcp" in metadata &&
    typeof metadata.arcMcp === "string" &&
    !/^mcphub_/i.test(action)
  )
    return "mcp." + metadata.arcMcp.toLowerCase()
  if (!/^mcphub_/i.test(action)) return action
  if (action.toLowerCase() === "mcphub_mcphub_search") return "mcp.discovery"
  if (
    action.toLowerCase() !== "mcphub_mcphub_call" ||
    !metadata ||
    typeof metadata !== "object" ||
    !("input" in metadata)
  )
    return "mcp.opaque"
  const input = metadata.input
  if (
    !input ||
    typeof input !== "object" ||
    !("server" in input) ||
    !("tool" in input) ||
    typeof input.server !== "string" ||
    typeof input.tool !== "string" ||
    !/^[\w-]+$/.test(input.server) ||
    !/^[\w-]+$/.test(input.tool)
  )
    return "mcp.opaque"
  return ("mcp." + input.server + "." + input.tool).toLowerCase()
}

// A conversation preference can restrict an action or ask the desktop to review it.
// It can never grant access. Only the window holding the matching user choice may reply.
const Conversation = Schema.Struct({
  revision: Schema.optional(Schema.Number),
  mode: Schema.Literals(["ask", "review", "full", "custom"]),
  rules: Schema.Tuple([EffectName, EffectName, EffectName, EffectName]),
})
const decodeConversation = Schema.decodeUnknownSync(Schema.fromJsonString(Conversation))

export async function conversation(root: string, session: string) {
  if (!/^ses_[a-zA-Z0-9_-]+$/.test(session)) return
  try {
    return decodeConversation(await readFile(path.join(root, "approvals", session + ".json"), "utf8"))
  } catch (error) {
    if (error instanceof Error && "code" in error && error.code === "ENOENT") return
    throw error
  }
}

export function review(
  preference: typeof Conversation.Type | undefined,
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
  if (mandatory || (rule.effect === "ask" && rule.origin !== "builtin")) return "ask"
  if (preference?.mode === "full" || custom === "allow") return "delegate"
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

export async function context(directory: string, internal: boolean) {
  const dirs = await paths(directory, internal)
  const [global, local] = await Promise.all([read(dirs.root), dirs.project === dirs.root ? empty : read(dirs.project)])
  return { ...dirs, global, local, internal }
}
export type Context = Awaited<ReturnType<typeof context>>

export async function record(dir: string, action: string, effect: string, origin: string) {
  await mkdir(dir, { recursive: true, mode: 0o700 })
  const file = path.join(dir, "history.jsonl")
  if (((await stat(file).catch(() => undefined))?.size ?? 0) > 262144)
    await rename(file, file + ".previous").catch((error: NodeJS.ErrnoException) => {
      if (error.code !== "ENOENT") throw error
    })
  await appendFile(
    file,
    JSON.stringify({ time: new Date().toISOString(), action: action.slice(0, 120), effect, origin }) + "\n",
    { mode: 0o600 },
  )
}

export function items(ctx: Context) {
  return Array.from(
    new Map([...ctx.global.items, ...ctx.local.items].map((i) => [i.kind + ":" + i.name.toLowerCase(), i])).values(),
  )
}

export const browserSource = "builtin:rocketwright"

export async function browserCommand(bin: string) {
  // Never search the project or the inherited PATH. Prefer the pinned engine when bundled.
  const bundle = path.isAbsolute(bin) ? path.resolve(bin, "../Resources/Rocketwright") : undefined
  const bundled = bundle && (await stat(bundle).catch(() => undefined))?.isDirectory()
  // A damaged bundle must not silently switch browser engines.
  if (bundled) {
    const node = await stat(path.join(bundle, "bin/node")).catch(() => undefined)
    const cli = await stat(path.join(bundle, "dist/cli.js")).catch(() => undefined)
    if (!node?.isFile() || !(node.mode & 0o111) || !cli?.isFile()) return
  }
  const dirs = bundled ? [bundle] : ["/opt/homebrew/bin", "/usr/local/bin", path.join(homedir(), ".local/bin")]
  for (const dir of dirs) {
    const command = path.join(dir, "rocketwright")
    const file = await stat(command).catch(() => undefined)
    if (!file?.isFile() || !(file.mode & 0o111)) continue
    return {
      command,
      args: [],
      env: {
        HOME: homedir(),
        PATH: [dir, "/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"].join(":"),
        SOFLUTION_AUTO_UPDATE: "0",
      },
    }
  }
}

export async function configuration(ctx: Context, bin: string, existing: boolean) {
  const docs = [ctx.root, ...(ctx.project === ctx.root ? [] : [ctx.project])]
  const active = ctx.internal ? [] : items(ctx).filter((i) => !i.disabled)
  const config = {
    instructions: docs.map((dir) => path.join(dir, "instructions.md")),
    skills: active.filter((i) => i.kind === "skill").map((i) => i.source),
    plugins: active.filter((i) => i.kind === "plugin").map((i) => i.source),
  }
  for (const dir of docs) {
    const settings = dir === ctx.root ? ctx.global : ctx.local
    if (!settings.instructions && !settings.preferences)
      config.instructions = config.instructions.filter((i) => i !== path.join(dir, "instructions.md"))
  }
  if (ctx.internal || existing || !bin || ctx.project === ctx.root) return config
  const home = path.join(ctx.project, "hub")
  const agents = path.join(home, "agents")
  const notes = path.join(ctx.project, "notes")
  await Promise.all([agents, notes].map((dir) => mkdir(dir, { recursive: true, mode: 0o700 })))
  const env = {
    HOME: home,
    PATH: "/usr/bin:/bin:/usr/sbin:/sbin",
    MCPHUB_HOME: home,
    MCPHUB_AGENTS_DIR: agents,
    MCPHUB_VAULT_SERVICE: "ArcCode-" + ctx.key,
    MCPHUB_AUTO_UPDATE: "0",
  }
  const memory =
    ctx.global.memory && ctx.local.memory
      ? {
          MemoryPilot: {
            command: path.join(bin, "MemoryPilot"),
            args: [],
            cwd: notes,
            env: {
              HOME: notes,
              MEMORYPILOT_HOME: notes,
              MEMORYPILOT_DB: path.join(notes, "notes.sqlite"),
              MEMORYPILOT_RELAY: "off",
              MEMORYPILOT_AUTO_UPDATE: "0",
            },
          },
        }
      : {}
  const browser = active.find(
    (item) => item.kind === "mcp" && item.source === browserSource && item.name === "rocketwright",
  )
  const launcher = browser && (await browserCommand(bin))
  const connectors = Object.fromEntries(
    active
      .filter((i) => i.kind === "mcp" && i.source !== browserSource && !/^(?:memorypilot|mcphub)$/i.test(i.name))
      .map((i) => [i.name, { url: i.source, auth: i.access === "oauth" ? "oauth" : "none" }]),
  )
  const serialized = JSON.stringify({
    mcpServers: { ...connectors, ...(launcher && { rocketwright: launcher }), ...memory },
  })
  if ((await readFile(path.join(home, "config.json"), "utf8").catch(() => undefined)) !== serialized)
    await write(home, "config.json", serialized)
  return {
    ...config,
    mcp: {
      servers: {
        McpHub: {
          type: "local",
          cwd: home,
          codemode: false,
          pool: false,
          command: [
            "/usr/bin/env",
            "-i",
            ...Object.entries(env).map(([k, v]) => k + "=" + v),
            path.join(bin, "McpHub"),
            "stdio",
          ],
        },
      },
    },
  }
}
