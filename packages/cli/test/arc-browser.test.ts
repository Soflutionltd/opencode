import { expect, test } from "bun:test"
import { writeFile } from "node:fs/promises"
import path from "node:path"
import { browserStatus, managedItems } from "../src/arc-settings"
import { tmpdir } from "./fixture/tmpdir"

test("managed browser follows hub precedence and exposes only display metadata", async () => {
  await using hub = await tmpdir()
  const file = path.join(hub.path, "config.json")
  const servers = { rocketwright: { command: "/private/path", env: { KEY: "private" } }, MemoryPilot: {}, _meta: {} }
  await writeFile(file, JSON.stringify({ servers }))
  expect(await managedItems(hub.path)).toEqual([{ name: "rocketwright", kind: "mcp", disabled: false }])
  await writeFile(file, JSON.stringify({ servers, mcpServers: { rocketwright: { disabled: true } } }))
  expect(await managedItems(hub.path)).toEqual([{ name: "rocketwright", kind: "mcp", disabled: true }])
  await writeFile(file, JSON.stringify({ servers, mcpServers: {} }))
  expect(await managedItems(hub.path)).toEqual([])
})

test("browser checks count only active profiles and discard identifying information", () => {
  const agent = "agent: dedicated browser (attach mode)\n"
  expect(
    browserStatus(
      agent + "chrome: Extension connected (Chrome)\nbrave-work: Extension connected (Brave)\nNot connected: test",
    ),
  ).toEqual({
    status: "connected",
    profiles: 2,
  })
  expect(browserStatus(agent + "No user browser connected.")).toEqual({ status: "offline" })
  for (const response of ["", agent, agent + "Relay unreachable", "Extension relay turned off", "unexpected"]) {
    expect(browserStatus(response)).toEqual({ status: "unknown" })
  }
})
