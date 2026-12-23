import type { BunPlugin } from "bun"

// A literal require lets Bun embed the matching Node-API binary, including
// when the desktop stages the CLI outside the application bundle.
export function agentPolicy(binary: string, onLoad?: () => void): BunPlugin {
  return {
    name: "arccode-agent",
    setup(build) {
      build.onLoad({ filter: /[/\\]session[/\\]runner[/\\]agent-policy\.ts$/ }, () => {
        onLoad?.()
        return {
          contents: `const policy = require(${JSON.stringify(binary)})
          export const StepPolicy = policy.StepPolicy
          export const settle = policy.settle`,
          loader: "js",
        }
      })
    },
  }
}
