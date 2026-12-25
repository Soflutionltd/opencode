import { expect, test } from "bun:test"
import { ArcControl } from "@opencode/util/arc-control"
import { tmpdir } from "./fixture/tmpdir"
import { mkdir, readFile, writeFile } from "node:fs/promises"
import path from "node:path"

const empty = ArcControl.empty
const rule = (action: string, effect: "allow" | "deny" | "ask", match = "") => ({
  ...empty,
  rules: [{ action, effect, match }],
})
test("local rules cannot weaken global restrictions, protected paths or sensitive commands", () => {
  expect(
    ArcControl.decision("/settings", rule("shell", "deny"), rule("shell", "allow"), "shell", ["git push"]).effect,
  ).toBe("deny")
  expect(ArcControl.decision("/settings", rule("shell", "allow"), empty, "shell", ["git push"]).effect).toBe("ask")
  for (const file of [
    "/project/.env",
    "/project/.env.local",
    "/project/id_ed25519",
    "/project/cert.pem",
    "/settings/settings.json",
  ]) {
    expect(ArcControl.decision("/settings", empty, rule("read", "allow"), "read", [file]).effect).toBe("deny")
  }
  expect(ArcControl.decision("/settings", empty, rule("shell", "deny", "deploy"), "shell", ["run deploy"]).effect).toBe(
    "deny",
  )
  expect(ArcControl.decision("/settings", empty, rule("shell", "deny", "deploy"), "shell", ["ls"]).effect).toBe("ask")
})
test("resolve real MCP destinations and keep admin operations out of the public profile", () => {
  const id = ArcControl.target("McpHub_mcphub_call", { input: { server: "Github", tool: "push" } })
  expect(id).toBe("mcp.github.push")
  expect(ArcControl.decision("/settings", rule(id, "deny"), rule("mcp", "allow"), id, ["*"]).effect).toBe("deny")
  expect(ArcControl.target("Github_push", { arcMcp: "Github.push" })).toBe(id)
  for (const action of ["McpHub_mcphub_batch", "McpHub_mcphub_run", "McpHub_mcphub_call"]) {
    const key = ArcControl.target(action, {})
    expect(ArcControl.decision("/settings", empty, empty, key, []).effect).toBe("deny")
  }
  expect(ArcControl.decision("/settings", empty, empty, "mcp.mcphub.connect", []).effect).toBe("deny")
  expect(
    ArcControl.decision("/settings", { ...empty, memory: false }, empty, "mcp.memorypilot.search_memory", []).effect,
  ).toBe("deny")
})
test("one isolated hub per folder and no replacement of existing installations", async () => {
  await using temp = await tmpdir()
  const ctx = {
    root: temp.path,
    project: path.join(temp.path, "p"),
    key: "branch",
    internal: false,
    global: empty,
    local: empty,
  }
  for (const internal of [true, false]) {
    expect(await ArcControl.configuration({ ...ctx, internal }, temp.path, !internal)).not.toHaveProperty("mcp")
  }
  const config = await ArcControl.configuration(ctx, temp.path, false)
  expect(Object.keys("mcp" in config ? config.mcp.servers : {})).toEqual(["McpHub"])
  const file = path.join(ctx.project, "hub", "config.json")
  expect(JSON.parse(await readFile(file, "utf8")).mcpServers.MemoryPilot.env.MEMORYPILOT_DB).toEqual(
    path.join(ctx.project, "notes", "notes.sqlite"),
  )
  await ArcControl.configuration({ ...ctx, local: { ...empty, memory: false } }, temp.path, false)
  expect(JSON.parse(await readFile(file, "utf8")).mcpServers).toEqual({})
})

test("the bundled browser needs explicit activation and a complete runtime", async () => {
  await using temp = await tmpdir()
  const bin = path.join(temp.path, "ArcCode.app", "Contents", "MacOS")
  const engine = path.resolve(bin, "../Resources/Rocketwright")
  const launcher = path.join(engine, "rocketwright")
  await mkdir(path.join(engine, "bin"), { recursive: true })
  await mkdir(path.join(engine, "dist"))
  await writeFile(launcher, "", { mode: 0o755 })
  expect(await ArcControl.browserCommand(bin)).toBeUndefined()
  await writeFile(path.join(engine, "bin/node"), "", { mode: 0o755 })
  await writeFile(path.join(engine, "dist/cli.js"), "")
  const ctx = {
    root: temp.path,
    project: path.join(temp.path, "project"),
    key: "browser",
    internal: false,
    global: { ...empty, memory: false },
    local: empty,
  }
  const file = path.join(ctx.project, "hub/config.json")
  const servers = async () => JSON.parse(await readFile(file, "utf8")).mcpServers
  await ArcControl.configuration(ctx, bin, false)
  expect(await servers()).toEqual({})
  const browser = { kind: "mcp", source: ArcControl.browserSource, name: "rocketwright", disabled: false } as const
  const active = { ...ctx, global: { ...ctx.global, items: [browser] } }
  await ArcControl.configuration(active, bin, false)
  expect((await servers()).rocketwright.command).toBe(launcher)
  const local = { ...empty, items: [{ ...browser, disabled: true }] }
  await ArcControl.configuration({ ...active, local }, bin, false)
  expect(await servers()).toEqual({})
})

test("conversation choices are scoped, validated and never grant access by themselves", async () => {
  await using dir = await tmpdir()
  await mkdir(path.join(dir.path, "approvals"))
  const file = path.join(dir.path, "approvals", "ses_one.json")
  await writeFile(file, JSON.stringify({ mode: "custom", rules: ["allow", "deny", "ask", "deny"] }))
  const custom = await ArcControl.conversation(dir.path, "ses_one")
  expect(await ArcControl.conversation(dir.path, "ses_two")).toBeUndefined()
  expect(await ArcControl.conversation(dir.path, "../ses_one")).toBeUndefined()
  const check = (action: string, value: string) =>
    ArcControl.review(
      custom,
      action,
      [value],
      ArcControl.decision(dir.path, empty, empty, action, [value]),
      "allow",
      false,
    )
  expect(check("edit", "file")).toBe("delegate")
  expect(check("edit", ".env")).toBe("deny")
  expect(check("shell", "ls")).toBe("reject")
  expect(check("external_directory", "/outside")).toBe("confirm")
  expect(check("mcp.discovery", "*")).toBe("reject")
  await writeFile(file, '{"mode":"full"}')
  await expect(ArcControl.conversation(dir.path, "ses_one")).rejects.toThrow()
})

test("manual and reviewed approvals fail closed and full access answers everything but denials", () => {
  const check = (mode: "review" | "full" | "ask", action: string, value: string, mandatory = false) =>
    ArcControl.review(
      { mode, rules: ["allow", "allow", "allow", "allow"] },
      action,
      [value],
      ArcControl.decision("/settings", empty, empty, action, [value]),
      "ask",
      mandatory,
    )
  expect(check("ask", "read", "README.md")).toBe("ask")
  expect(check("review", "read", "README.md")).toBe("delegate")
  expect(check("review", "read", "../README.md")).toBe("ask")
  expect(check("review", "shell", "pwd > file")).toBe("ask")
  expect(check("full", "shell", "rm file")).toBe("delegate")
  expect(check("full", "edit", "file", true)).toBe("delegate")
  expect(check("review", "edit", "file", true)).toBe("ask")
  expect(check("full", "edit", "file")).toBe("delegate")
  expect(check("full", "edit", "/settings/config")).toBe("deny")
  const full = { mode: "full", rules: ["ask", "ask", "ask", "ask"] } as const
  const guarded = ArcControl.decision("/settings", empty, rule("edit", "ask"), "edit", ["file"])
  expect(ArcControl.review(full, "edit", ["file"], guarded, "allow", false)).toBe("delegate")
  expect(ArcControl.review(full, "edit", ["file"], guarded, "deny", false)).toBe("deny")
})
