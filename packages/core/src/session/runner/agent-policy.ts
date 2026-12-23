import type { SessionStep } from "./step.js"

// Portable implementation for non-ArcCode hosts. ArcCode's Mac build replaces this
// module with the native implementation in core/native/agent at bundle time.
export function settle(finish: string, visible: boolean, pending: boolean, endsTurn: boolean, lastStep: boolean) {
  const follow = pending && !endsTurn && !lastStep
  if (finish === "length") return follow ? "length-continue" : "length"
  if (finish === "stop" && !visible) return "empty"
  return follow ? "continue" : "idle"
}

export class StepPolicy {
  canCompact = true
  canRequireSignature = true
  canRecoverFull = true
  private media = 4

  get canTrimMedia() {
    return this.media > 0
  }

  advance(event: SessionStep.Outcome["_tag"], needsContinuation: boolean, streak: number) {
    switch (event) {
      case "Completed":
        return needsContinuation ? "continue" : "idle"
      case "Retry":
        return "wait"
      case "OutputLimit":
        if (streak >= 3) return "fail-length"
        return needsContinuation ? "continue" : "resume-length"
      case "EmptyResponse":
        return streak >= 3 ? "fail-empty" : "resume-empty"
      case "Compacted":
        if (!this.canCompact) break
        this.canCompact = false
        return "reload"
      case "TrimMedia":
        if (!this.canTrimMedia) break
        this.media--
        return "retry"
      case "RequireSignature":
        if (!this.canRequireSignature) break
        this.canRequireSignature = false
        return "retry"
      case "RecoverFull":
        if (!this.canRecoverFull) break
        this.canRecoverFull = false
        return "retry"
    }
    throw new Error(`Unexpected agent transition: ${event}`)
  }
}
