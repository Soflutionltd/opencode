export * as ClaudeIntegration from "./integration.js"

import type { Context } from "@opencode/plugin/effect/plugin"
import { Effect, Schema, Stream, SubscriptionRef } from "effect"
import type { IntegrationConnection } from "../../../integration/connection.js"
import { Rpc } from "../../../rpc.js"
import { ProviderRefresh } from "../refresh.js"
import type { ClaudeIO } from "./claude/io.js"
import { ClaudeProbe } from "./claude/probe.js"
import { ClaudeQueryOptions } from "./claude/query-options.js"
import type { ClaudeStatus } from "./claude/status.js"
import { ClaudeProvider } from "./provider.js"

export const METHOD_ID = "claude-login"

const quotaIdentity = Rpc.define({
  id: "arccode.claude",
  methods: {
    matches: {
      input: Schema.toStandardSchemaV1(
        Schema.Struct({
          credentialID: Schema.String,
          modelID: Schema.String,
          email: Schema.String.check(Schema.isMaxLength(254)),
        }),
      ),
      output: Schema.toStandardSchemaV1(Schema.Boolean),
    },
  },
  events: {},
})

export const register = Effect.fn("ClaudeIntegration.register")(function* (
  ctx: Context,
  status: ClaudeStatus.Interface,
  io: ClaudeIO.Interface,
) {
  if (ctx.app.channel === "arccode-internal" || ctx.app.channel === "arccode") {
    yield* ctx.rpc
      .register(quotaIdentity, {
        matches: ({ credentialID, modelID, email }) =>
          Effect.gen(function* () {
            const normalized = email.trim().toLowerCase()
            if (!/^[^\s@]+@[^\s@]+$/.test(normalized)) return false
            const active = yield* ctx.integration.connection.active(ClaudeProvider.ID)
            if (
              active?.type !== "credential" ||
              active.method !== "external" ||
              active.status ||
              active.id !== credentialID
            )
              return false
            const executable = io.which()
            if (!executable) return false
            const provider = yield* ctx.provider.get({ providerID: ClaudeProvider.ID })
            const models = yield* ctx.model.list()
            const model = models.data.find((item) => item.providerID === ClaudeProvider.ID && item.id === modelID)
            if (!model) return false
            // A rotating account pool or a login override cannot identify one subscription.
            const settings = { ...provider.data.settings, ...model.settings }
            if (ClaudeQueryOptions.configDirs(settings.configDir).length > 1) return false
            const overridesLogin = model.variants.some((variant) => {
              const env = ClaudeQueryOptions.connectionEnv(variant)
              return env.CLAUDE_CONFIG_DIR || customLogin(env)
            })
            if (overridesLogin) return false
            const connection = ClaudeQueryOptions.withoutDefaultFolder(
              ClaudeQueryOptions.connectionEnv({ settings, headers: { ...provider.data.headers, ...model.headers } }),
              io,
            )
            const options = ClaudeQueryOptions.base({ executable, io, connection })
            if (options.env && customLogin(options.env)) return false
            // Claude Code can switch accounts without changing ArcCode's external credential ID.
            const { account } = yield* ClaudeProbe.run(options, "account")
            return (
              account.apiProvider === "firstParty" &&
              !account.apiKeySource &&
              !!account.subscriptionType &&
              ClaudeProbe.isLoggedIn(account) &&
              account.email?.trim().toLowerCase() === normalized
            )
          }).pipe(
            Effect.timeout("10 seconds"),
            Effect.catch(() => Effect.succeed(false)),
          ),
      })
      .pipe(Effect.orDie)
  }
  yield* ctx.integration.transform((editor) => {
    editor.update(ClaudeProvider.ID, (integration) => {
      integration.name = "Claude Agent"
    })
    editor.method.update({
      integrationID: ClaudeProvider.ID,
      method: { id: METHOD_ID, type: "external", label: "Claude Agent" },
    })
  })

  yield* SubscriptionRef.changes(status.state).pipe(
    Stream.runForEach((state) =>
      Effect.gen(function* () {
        if (state.type === "checking") return
        const connection = yield* ctx.integration.connection.active(ClaudeProvider.ID)
        if (!connection) return
        yield* ctx.integration.connection.status({
          integrationID: ClaudeProvider.ID,
          connection,
          status: problem(state),
        })
      }),
    ),
    Effect.forkScoped,
  )

  // Check again when the user connects. opencode keeps a problem per connection, so a new connection starts with
  // none, and the user may have just run `claude auth login`.
  yield* ProviderRefresh.onSwitch(ClaudeProvider.ID, status.refresh())
})

function customLogin(env: Readonly<Record<string, string | undefined>>) {
  return Boolean(
    env.ANTHROPIC_API_KEY ||
      env.ANTHROPIC_AUTH_TOKEN ||
      env.ANTHROPIC_BASE_URL ||
      env.ANTHROPIC_CUSTOM_HEADERS ||
      env.CLAUDE_CODE_OAUTH_TOKEN,
  )
}

function problem(state: ClaudeStatus.State): IntegrationConnection.Status | undefined {
  if (state.type === "missing")
    return {
      status: "needs_auth",
      message: "Claude Code is not installed. Install it, then run `claude auth login`.",
      url: "https://code.claude.com/docs/en/setup",
    }
  // The message already says what went wrong with Claude Code.
  if (state.type === "failed") return { status: "needs_auth", message: state.message }
  if (state.type === "ready" && !ClaudeProbe.isLoggedIn(state.probe.account))
    return { status: "needs_auth", message: ClaudeProbe.loginMessage(state.configDir) }
  return undefined
}
