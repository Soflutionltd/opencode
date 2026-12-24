import { Schema } from "effect"
import { Hash } from "@opencode/util/hash"
import { PluginPromise } from "./promise.js"
import { start } from "./native-extension.js"

const opened = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Struct({ id: Schema.String })))
const registered = Schema.decodeUnknownSync(
  Schema.fromJsonString(
    Schema.Struct({
      tools: Schema.Array(
        Schema.Struct({
          name: Schema.String,
          description: Schema.String,
          input: Schema.Record(Schema.String, Schema.Unknown),
        }),
      ),
    }),
  ),
)
const completed = Schema.decodeUnknownSync(Schema.fromJsonString(Schema.Struct({ content: Schema.String })))

export async function isolated(source: string) {
  const spawn = start
  if (!spawn) throw new Error("Isolated extensions require the ArcCode native host")
  const frame = JSON.stringify({ op: "open", source })
  // Discovery must not leave a child behind for a disabled or duplicate generation.
  const preview = await spawn()
  const { id } = await preview
    .request(frame)
    .then(opened)
    .finally(() => preview.close())
  return {
    version: Hash.sha256(source),
    plugin: PluginPromise.fromPromise({
      id,
      async setup(context) {
        const worker = await spawn()
        try {
          const loaded = opened(await worker.request(frame))
          if (loaded.id !== id) throw new Error("Extension changed identity during activation")
          const { tools } = registered(await worker.request(JSON.stringify({ op: "setup", options: context.options })))
          await context.tool.transform((editor) => {
            for (const tool of tools) {
              editor.add({
                ...tool,
                async execute(input) {
                  return completed(await worker.request(JSON.stringify({ op: "call", name: tool.name, input })))
                },
              })
            }
          })
          return () => worker.close()
        } catch (error) {
          await worker.close()
          throw error
        }
      },
    }),
  }
}
