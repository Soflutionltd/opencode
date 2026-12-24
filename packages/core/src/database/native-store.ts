// The internal Mac bundle binds the Rust store here. Other hosts, injected
// connections and in-memory databases keep the caller's SQLite driver.
export interface Connection {
  readonly query: (request: string) => Promise<string>
  readonly close: () => Promise<string>
}

export const open: ((filename: string) => Connection) | undefined = undefined
