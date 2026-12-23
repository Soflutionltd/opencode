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

type Phase = "Fresh" | "Forced" | "Continue" | "BetweenTurns"
type Pending = "Promote" | "Empty" | "Parked" | "move" | "compaction"

// Without a native binding, SessionInbox operates directly on the original items.
export const nativePlan: ((kinds: string, reach: string) => number[]) | undefined = undefined

export function inboxReach(phase: Phase, entering: boolean, steerOnly: boolean) {
  if (phase === "Continue") return entering ? "control" : "steer"
  return steerOnly ? "control" : "input"
}

export class DrainPolicy {
  private entering = true
  private hooked = false

  constructor(
    public phase: Phase,
    public step: number,
    private readonly steerOnly: boolean,
  ) {}

  get reach() {
    return inboxReach(this.phase, this.entering, this.steerOnly)
  }

  get promotion(): "steer" | "input" {
    return this.entering && this.phase !== "Continue" && !this.steerOnly ? "input" : "steer"
  }

  boundary(pending: Pending, steered: boolean) {
    if (this.phase !== "Continue" && !steered) {
      this.entering = true
      this.step = 1
    }
    if (pending === "move" || pending === "compaction") {
      if (this.phase === "Forced") this.phase = "Fresh"
      return pending === "move" ? "move" : "compact"
    }
    if ((this.phase === "BetweenTurns" || this.phase === "Fresh") && pending !== "Promote")
      return this.phase === "BetweenTurns" && pending === "Empty" ? "idle" : "complete"
    const first =
      !this.hooked && (this.phase === "Fresh" || this.phase === "Forced" || (this.phase === "BetweenTurns" && !steered))
    this.hooked = true
    return first ? "first" : "step"
  }

  promoted() {
    this.step = 1
  }

  finish(continuing: boolean) {
    this.hooked = false
    this.entering = false
    this.step++
    this.phase = continuing ? "Continue" : "BetweenTurns"
  }
}

export class ToolBatch {
  private readonly terminal: boolean[] = []
  ended = false

  constructor(private readonly lastStep: boolean) {}

  dispatch(hosted: boolean, terminal: boolean) {
    if (hosted) return "hosted"
    this.terminal.push(terminal)
    return this.lastStep && !terminal ? "blocked" : "execute"
  }

  succeeded(slot: number) {
    if (this.terminal[slot] === undefined) throw new Error("Unknown tool slot")
    this.ended ||= this.terminal[slot]
  }
}

export function completeTools(exits: {
  retry: boolean
  streamFailed: boolean
  interaction: boolean
  user: boolean
  closed: boolean
  interrupted: boolean
  toolFailed: boolean
  joinFailed: boolean
}) {
  if (exits.retry && !exits.interaction && !exits.interrupted) return "retry"
  if (exits.streamFailed) return "stream"
  if (exits.interaction) {
    if (exits.user) return "stop"
    return exits.closed ? "resume" : "interrupt"
  }
  if (exits.interrupted && exits.toolFailed) return "tool"
  if (exits.interrupted && exits.joinFailed) return "join"
  return "settle"
}

export function socketTimeout(session: boolean, websocket: boolean, defaultTimeout: number, timeout?: number) {
  return session && websocket ? (timeout ?? defaultTimeout) : null
}

export const nativeBounds: ((bytes: Uint8Array, maxBytes: number, maxLines: number) => [number, number]) | undefined =
  undefined

export const nativeNotRun:
  | ((kind: string, hint: string, notSent: boolean, code: string, status?: number) => boolean)
  | undefined = undefined

export const NativeReconnect:
  | (new () => {
      decide(
        now: number,
        offline: boolean,
        timeout: boolean,
        retryable: boolean,
        random: number,
        retryAfter?: number,
      ): {
        attempt: number
        delay: number
        retry: boolean
      } | null
    })
  | undefined = undefined

export const ResponseStream:
  | (new () => {
      post(
        endpoint: string,
        headers: Record<string, string>,
        body: Buffer,
      ): Promise<{ status: number; headers: [string, string][] }>
      chunk(): Promise<Uint8Array | null>
      cancel(): void
    })
  | undefined = undefined

export interface SocketConnection {
  connect(url: string, headers: Readonly<Record<string, string>>): Promise<void>
  read(): Promise<{ text: string; binary?: Uint8Array; code?: number }>
  sendText(text: string): void
  sendBytes(bytes: Uint8Array): void
  close(code: number, reason: string): void
}

export const ResponseSocket: (new () => SocketConnection) | undefined = undefined

export const GrantRequest:
  | (new () => {
      cancel(): void
      post(
        url: string,
        agent: string,
        mime: string,
        body: string,
      ): Promise<{ status: number; body: Uint8Array<ArrayBuffer> }>
    })
  | undefined = undefined

export const MessageFrames:
  | (new () => {
      push(chunk: Uint8Array, limit: number): { lines: Uint8Array[]; oversized: boolean }
    })
  | undefined = undefined

export const readLocal: ((path: string, offset: number, length?: number) => Promise<Uint8Array | null>) | undefined =
  undefined

export class AccountCycle {
  private tried = 0
  current: number

  constructor(
    private readonly count: number,
    preferred?: number,
  ) {
    this.current = preferred !== undefined && preferred >= 0 && preferred < count ? preferred : 0
  }

  advance(limited: boolean, visible: boolean) {
    if (visible || !limited || this.tried + 1 >= this.count) return null
    this.tried++
    this.current = (this.current + 1) % this.count
    return this.current
  }
}
