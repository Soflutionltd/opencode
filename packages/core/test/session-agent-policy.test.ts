import { describe, expect, test } from "bun:test"
import { settle, StepPolicy } from "@opencode/core/session/runner/agent-policy"

describe("agent step policy", () => {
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
