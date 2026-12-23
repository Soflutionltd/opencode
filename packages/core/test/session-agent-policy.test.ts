import { describe, expect, test } from "bun:test"
import { completeTools, settle, socketTimeout, StepPolicy, ToolBatch } from "@opencode/core/session/runner/agent-policy"

describe("agent step policy", () => {
  test("hosted calls leave local slots intact and a late success cannot undo a terminal tool", () => {
    const batch = new ToolBatch(false)
    expect(batch.dispatch(true, true)).toBe("hosted")
    expect(batch.dispatch(false, false)).toBe("execute")
    expect(batch.dispatch(false, true)).toBe("execute")
    expect(batch.ended).toBe(false)
    batch.succeeded(1)
    expect(batch.ended).toBe(true)
    batch.succeeded(0)
    expect(batch.ended).toBe(true)
    expect(() => batch.succeeded(2)).toThrow()
  })

  test("the last step blocks local work but still permits its terminal tool", () => {
    const batch = new ToolBatch(true)
    expect(batch.dispatch(false, false)).toBe("blocked")
    expect(batch.dispatch(false, true)).toBe("execute")
    batch.succeeded(1)
    expect(batch.ended).toBe(true)
  })

  test("a declined interaction or an interruption takes precedence over retry", () => {
    const exits = {
      retry: true,
      streamFailed: false,
      interaction: false,
      user: false,
      closed: false,
      interrupted: false,
      toolFailed: false,
      joinFailed: false,
    }
    expect(completeTools(exits)).toBe("retry")
    expect(completeTools({ ...exits, interaction: true, user: true })).toBe("stop")
    expect(completeTools({ ...exits, interaction: true, closed: true })).toBe("resume")
    expect(completeTools({ ...exits, interrupted: true, toolFailed: true })).toBe("tool")
    expect(completeTools({ ...exits, interrupted: true, joinFailed: true })).toBe("join")
  })

  test("only a session WebSocket receives an idle timeout", () => {
    expect(socketTimeout(false, true, 500)).toBeNull()
    expect(socketTimeout(true, false, 500)).toBeNull()
    expect(socketTimeout(true, true, 500)).toBe(500)
    expect(socketTimeout(true, true, 500, 0)).toBe(0)
  })

  test("a terminal tool or the last allowed step prevents tool continuation", () => {
    expect(settle("tool-calls", true, true, false, false)).toBe("continue")
    expect(settle("tool-calls", true, true, true, false)).toBe("idle")
    expect(settle("tool-calls", true, true, false, true)).toBe("idle")
    expect(settle("stop", false, false, false, false)).toBe("empty")
    expect(settle("length", true, true, false, false)).toBe("length-continue")
    expect(settle("length", true, true, false, true)).toBe("length")
  })

  test("a third truncation takes precedence over a pending tool", () => {
    const policy = new StepPolicy()
    expect(policy.advance("OutputLimit", true, 2)).toBe("continue")
    expect(policy.advance("OutputLimit", true, 3)).toBe("fail-length")
    expect(policy.advance("OutputLimit", false, 1)).toBe("resume-length")
    expect(policy.advance("EmptyResponse", false, 2)).toBe("resume-empty")
    expect(policy.advance("EmptyResponse", false, 3)).toBe("fail-empty")
  })

  test("only the step that committed a recovery spends that allowance", () => {
    const first = new StepPolicy()
    const other = new StepPolicy()
    expect(first.advance("Retry", false, 0)).toBe("wait")
    expect(first.advance("Compacted", false, 0)).toBe("reload")
    expect(first.canCompact).toBe(false)
    expect(first.advance("RequireSignature", false, 0)).toBe("retry")
    expect(first.canRequireSignature).toBe(false)
    expect(first.advance("RecoverFull", false, 0)).toBe("retry")
    expect(first.canRecoverFull).toBe(false)
    for (let attempt = 0; attempt < 4; attempt++) {
      expect(first.canTrimMedia).toBe(true)
      expect(first.advance("TrimMedia", false, 0)).toBe("retry")
    }
    expect(first.canTrimMedia).toBe(false)
    for (const event of ["Compacted", "RequireSignature", "RecoverFull", "TrimMedia"] as const)
      expect(() => first.advance(event, false, 0)).toThrow("Unexpected agent transition")
    expect(other.canCompact && other.canRequireSignature && other.canRecoverFull && other.canTrimMedia).toBe(true)
    expect(other.advance("Completed", false, 0)).toBe("idle")
    expect(first.advance("Completed", true, 0)).toBe("continue")
  })
})
