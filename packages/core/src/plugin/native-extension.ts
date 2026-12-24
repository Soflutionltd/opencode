// The ArcCode build binds the process supervisor here.
export interface Worker {
  readonly request: (frame: string) => Promise<string>
  readonly close: () => Promise<void>
}

export const start: (() => Promise<Worker>) | undefined = undefined
