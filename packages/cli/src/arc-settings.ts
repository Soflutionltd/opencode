import { ArcControl } from "@opencode/util/arc-control"
import { Schema } from "effect"
import { homedir } from "node:os"
import { access, readFile, realpath, readdir } from "node:fs/promises"
import path from "node:path"
import { spawn } from "node:child_process"
import { createInterface } from "node:readline"
import { OPENCODE_VERSION } from "./version"

const request = Schema.Struct({
  op: Schema.Literals(["list", "save", "simulate", "notes", "connect", "browser"]),
  local: Schema.Boolean,
  state: Schema.optional(ArcControl.Settings),
  action: Schema.optional(Schema.String),
  value: Schema.optional(Schema.String),
  offset: Schema.optional(Schema.Number),
})

export async function settings(internal: boolean, folder: string, bin: string, raw: string) {
  const cmd = Schema.decodeUnknownSync(Schema.fromJsonString(request))(raw)
  if (folder && !path.isAbsolute(folder)) throw Error("folder")
  const ctx = await ArcControl.context(folder, internal)
  if (cmd.local && !folder) throw Error("folder")
  const dir = cmd.local ? ctx.project : ctx.root
  const state = cmd.local ? ctx.local : ctx.global
  if (cmd.op === "simulate") {
    const action = cmd.action ?? ""
    return ArcControl.decision(
      ctx.root,
      ctx.global,
      cmd.local ? ctx.local : ArcControl.empty,
      action,
      [cmd.value ?? ""],
      ctx.internal,
    )
  }
  if (cmd.op === "save" && cmd.state) {
    const settings = cmd.state
    if (internal && (settings.items.length || settings.memory !== state.memory)) throw Error("managed")
    if (
      settings.rules.some(
        (rule) =>
          !/^([a-z_]+|mcp\.[\w-]+\.[\w-]+)$/.test(rule.action) ||
          rule.match.length > 512 ||
          (rule.action.startsWith("mcp") && rule.match !== ""),
      )
    )
      throw Error("rule")
    const seen = new Set<string>()
    for (const item of settings.items) {
      const id = item.kind + ":" + item.name.toLowerCase()
      if (!/^[a-zA-Z0-9_-]{1,80}$/.test(item.name) || /^(mcphub|memorypilot)$/i.test(item.name) || seen.has(id))
        throw Error("name")
      seen.add(id)
      if (item.kind === "mcp" && item.name === "rocketwright" && item.source === ArcControl.browserSource) {
        const active = state.items.some(
          (current) =>
            current.kind === item.kind &&
            current.name === item.name &&
            current.source === item.source &&
            !current.disabled,
        )
        if (!active && !item.disabled && !(await ArcControl.browserCommand(bin))) throw Error("browser")
        continue
      }
      if (item.kind === "mcp") {
        const url = new URL(item.source)
        if (
          url.protocol !== "https:" ||
          url.username ||
          url.password ||
          url.search ||
          url.hash ||
          url.hostname === "localhost" ||
          /^(?:127\.|0\.|169\.254\.|192\.168\.|10\.|172\.(?:1[6-9]|2\d|3[01])\.|\[)/.test(url.hostname)
        )
          throw Error("url")
      }
      if (item.kind === "skill") {
        if (!path.isAbsolute(item.source)) throw Error("skill")
        await access(path.join(await realpath(item.source), "SKILL.md"))
      }
      if (
        item.kind === "plugin" &&
        !/^(?:@[a-z\d-]+\/)?[a-z\d-]+@\d+\.\d+\.\d+$/.test(item.source) &&
        !/^git\+https:\/\/github\.com\/anomalyco\/opencode\.git#path:packages\/plugins\/(?:s3|cloudflare|vercel)-artifacts$/.test(
          item.source,
        )
      )
        throw Error("plugin")
    }
    await ArcControl.write(
      dir,
      "instructions.md",
      [settings.instructions, settings.preferences].filter(Boolean).join("\n\n"),
    )
    await ArcControl.write(dir, "settings.json", JSON.stringify(settings))
    return { saved: true }
  }
  if (cmd.op === "notes" && folder && cmd.local && !internal) {
    const notes = path.join(dir, "notes")
    const file = path.join(notes, "notes.sqlite")
    if (!(await Bun.file(file).exists())) return { items: [], total: 0 }
    const child = spawn(path.join(bin, "MemoryPilot"), ["--settings"], {
      cwd: notes,
      env: { HOME: notes, MEMORYPILOT_HOME: notes, MEMORYPILOT_DB: file },
      stdio: ["pipe", "pipe", "ignore"],
      timeout: 15000,
    })
    child.stdin.end(JSON.stringify({ id: 1, method: "list", params: { offset: cmd.offset ?? 0 } }) + "\n")
    for await (const line of createInterface({ input: child.stdout })) {
      return Schema.decodeUnknownSync(
        Schema.fromJsonString(
          Schema.Struct({ result: Schema.Struct({ items: Schema.Array(Schema.String), total: Schema.Number }) }),
        ),
      )(line).result
    }
    throw Error("notes")
  }
  if (cmd.op === "browser") {
    if (internal) {
      const managed = await managedItems()
      const browser = managed.find((item) => item.kind === "mcp" && item.name === "rocketwright")
      if (!browser || ("disabled" in browser && browser.disabled))
        return { status: browser ? "disabled" : "unconfigured" }
      return hubRequest(
        {
          command: [
            "/usr/bin/env",
            "-i",
            "HOME=" + homedir(),
            "PATH=/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            "MCPHUB_AUTO_UPDATE=0",
            path.join(bin, "McpHub"),
            "stdio",
          ],
          cwd: homedir(),
        },
        { type: "browser" },
      )
    }
    if (!folder) throw Error("folder")
    const browser = ArcControl.items(ctx).find(
      (item) => item.kind === "mcp" && item.name.toLowerCase() === "rocketwright",
    )
    if (browser?.source !== ArcControl.browserSource || browser.name !== "rocketwright")
      return { status: "unconfigured" }
    if (browser.disabled) return { status: "disabled" }
    if (!(await ArcControl.browserCommand(bin))) return { status: "launcher" }
    const config = await ArcControl.configuration(ctx, bin, false)
    if (!("mcp" in config)) throw Error("folder")
    return hubRequest(config.mcp.servers.McpHub, { type: "browser" })
  }
  if (cmd.op === "connect" && folder && !internal) {
    const item = ArcControl.items(ctx).find((i) => i.kind === "mcp" && i.name === cmd.value && !i.disabled)
    if (!item) throw Error("name")
    const config = await ArcControl.configuration(ctx, bin, false)
    if (!("mcp" in config)) throw Error("folder")
    return hubRequest(config.mcp.servers.McpHub, { type: "connect", name: item.name })
  }
  const lines = await readFile(path.join(dir, "history.jsonl"), "utf8").catch((error: NodeJS.ErrnoException) => {
    if (error.code === "ENOENT") return ""
    throw error
  })
  const history = lines
    .trim()
    .split("\n")
    .filter(Boolean)
    .slice(-200)
    .reverse()
    .map((line) => JSON.parse(line) as unknown)
  const catalog = path.resolve(bin, "../Resources/Arc/skills")
  return {
    state,
    global: ctx.global,
    history,
    internal,
    folder: path.basename(folder),
    catalog,
    managed: internal ? await managedItems() : [],
    browserAvailable: !internal && !!(await ArcControl.browserCommand(bin)),
    standard: ArcControl.standard,
    bundled:
      !internal &&
      (await Bun.file(path.join(bin, "McpHub")).exists()) &&
      (await Bun.file(path.join(bin, "MemoryPilot")).exists()),
  }
}

// Never pass connection URLs, environment variables or arguments to the view.
export async function managedItems(hub = path.join(homedir(), ".McpHub")) {
  const visible = (name: string) => /^[\w.-]{1,100}$/.test(name) && !/^(?:memorypilot|mcphub|\.)/i.test(name)
  const entries = async (kind: "skill" | "plugin") => {
    const dirs = await readdir(path.join(hub, "agents", kind + "s"), { withFileTypes: true }).catch(
      (error: NodeJS.ErrnoException) => {
        if (error.code === "ENOENT") return []
        throw error
      },
    )
    return dirs.filter((i) => i.isDirectory() && visible(i.name)).map((i) => ({ kind, name: i.name }))
  }
  const file = Bun.file(path.join(hub, "config.json"))
  const config = (await file.exists())
    ? Schema.decodeUnknownSync(
        Schema.fromJsonString(
          Schema.Struct({
            mcpServers: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
            servers: Schema.optional(Schema.Record(Schema.String, Schema.Unknown)),
          }),
        ),
      )(await file.text())
    : undefined
  // Match McpHub's precedence when both formats are present.
  const servers = config?.mcpServers ?? config?.servers ?? {}
  return [
    ...Object.entries(servers)
      .filter(([name]) => visible(name) && !name.startsWith("_"))
      .map(([name, entry]) => ({
        kind: "mcp" as const,
        name,
        disabled: !!entry && typeof entry === "object" && "disabled" in entry && entry.disabled === true,
      })),
    ...(await entries("skill")),
    ...(await entries("plugin")),
  ]
}

type Hub = { command: string[]; cwd: string }

export function browserStatus(text: string) {
  // Discard profile names, labels and all other relay output at the CLI boundary.
  const profiles = text.split("\n").filter((line) => /^[\w.-]+: Extension connected \(/.test(line)).length
  if (profiles) return { status: "connected", profiles }
  if (/^No user browser connected\./m.test(text)) return { status: "offline" }
  return { status: "unknown" }
}

// Keep the isolated stdio process alive until OAuth completes or the user cancels.
async function hubRequest(server: Hub, request: { type: "connect"; name: string } | { type: "browser" }) {
  const child = spawn(server.command[0], server.command.slice(1), {
    cwd: server.cwd,
    env: {},
    timeout: request.type === "browser" ? 12000 : 310000,
    stdio: ["pipe", "pipe", "ignore"],
  })
  const send = (id: number | undefined, method: string, params: unknown) =>
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n")
  const call = (tool: "connect" | "ready") =>
    send(2, "tools/call", {
      name: "mcphub_call",
      arguments:
        request.type === "browser"
          ? { server: "rocketwright", tool: "fl_extension", arguments: { tabs: false } }
          : {
              server: "mcphub",
              tool,
              arguments: tool === "connect" ? { name: request.name } : { server: request.name },
            },
    })
  try {
    send(1, "initialize", {
      protocolVersion: "2025-06-18",
      capabilities: {},
      clientInfo: { name: "ArcCode", version: OPENCODE_VERSION },
    })
    for await (const line of createInterface({ input: child.stdout })) {
      const message = JSON.parse(line) as {
        id?: number
        error?: unknown
        result?: { isError?: boolean; content?: { text: string }[] }
      }
      if (!message.id) continue
      if (message.error || message.result?.isError) {
        if (request.type === "browser") return { status: "unknown" }
        throw Error("connect")
      }
      if (message.id === 1) {
        send(undefined, "notifications/initialized", {})
        call("connect")
        continue
      }
      if (message.id !== 2) continue
      if (request.type === "browser") return browserStatus(message.result?.content?.[0]?.text ?? "")
      const reply = JSON.parse(message.result?.content?.[0]?.text ?? "{}") as { status?: string; ok?: boolean }
      if (reply.status === "ready") return { connected: true }
      if (!reply.ok) throw Error("connect")
      await Bun.sleep(2000)
      call("ready")
    }
    if (request.type === "browser") return { status: "unknown" }
    throw Error("connect")
  } finally {
    child.stdin.end()
    child.kill()
  }
}
