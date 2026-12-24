// Portable host. The Mac bundle binds these three classes directly to the Rust engine.
export class RunState {
  stopping = false
  silenced = false
  private settled = false
  private notified = false
  private interrupted = false

  get joinable() {
    return !this.stopping && !this.settled
  }
  silence() {
    this.silenced = !this.stopping
  }
  interrupt() {
    this.interrupted = true
    if (!this.joinable) return false
    this.stopping = true
    return true
  }
  settle() {
    this.settled = true
  }
  poke() {
    this.notified = true
  }
  beginCheck() {
    this.notified = false
    this.interrupted = false
  }
  retry(next: boolean) {
    return this.interrupted || (!next && this.notified)
  }
}

export class ApprovalIndex {
  private entries = new Map<
    string,
    { session: string; message: string | undefined; required: boolean; claimed: boolean }
  >()
  insert(id: string, session: string, message: string | undefined, required: boolean) {
    if (this.entries.has(id)) return false
    this.entries.set(id, { session, message, required, claimed: false })
    return true
  }
  claim(id: string) {
    const entry = this.entries.get(id)
    if (!entry || entry.claimed) return false
    entry.claimed = true
    return true
  }
  release(id: string) {
    const entry = this.entries.get(id)
    if (entry) entry.claimed = false
  }
  remove(id: string) {
    this.entries.delete(id)
  }
  close() {
    const ids = [...this.entries].flatMap(([id, entry]) => (entry.claimed ? [] : [id]))
    this.entries.clear()
    return ids
  }
  session(session: string) {
    return [...this.entries].flatMap(([id, entry]) => (entry.session === session ? [id] : []))
  }
  siblings(session: string, message: string | undefined) {
    return [...this.entries].flatMap(([id, entry]) =>
      !entry.claimed && entry.session === session && entry.message === message ? [id] : [],
    )
  }
  recheck() {
    return [...this.entries].flatMap(([id, entry]) => (!entry.claimed && !entry.required ? [id] : []))
  }
}

export class PluginPlan {
  private definitions: string[]
  private enabled: Set<string>
  private guarded: Set<string>
  private packages = new Map<string, string>()
  constructor(
    private pre: string[],
    private post: string[],
    guarded: string[],
  ) {
    this.definitions = [...pre, ...post]
    this.enabled = new Set(this.definitions)
    this.guarded = new Set(guarded)
  }
  select(target: string, remove: boolean) {
    const matches = [...this.definitions, ...this.packages.values()].filter(
      (id) => target === "*" || (target.endsWith(".*") ? id.startsWith(target.slice(0, -1)) : target === id),
    )
    for (const id of matches) {
      if (!remove) this.enabled.add(id)
      else if (!this.guarded.has(id)) this.enabled.delete(id)
    }
    return matches.length > 0 || target === "*" || target.endsWith(".*") || target.startsWith("opencode.")
  }
  replace(target: string, id?: string) {
    const previous = this.packages.get(target)
    if (previous !== undefined) this.enabled.delete(previous)
    if (id === undefined) {
      this.packages.delete(target)
      return
    }
    this.packages.set(target, id)
    this.enabled.add(id)
  }
  order(packages: string[]) {
    const seen = new Set<string>()
    return [...this.pre, ...packages, ...this.post].map((id) => {
      if (!this.enabled.has(id)) return 0
      if (seen.has(id)) return 2
      seen.add(id)
      return 1
    })
  }
}
