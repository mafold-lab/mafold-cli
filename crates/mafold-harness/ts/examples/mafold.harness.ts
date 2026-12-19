// A whole harness in one file: the built-in loop, the daemon's tools, one
// tool of its own and a hook that logs every tool call. Put it in the agent's
// working folder as `mafold.harness.ts`; it is read again every turn.
import { harness, definePlugin, defaultLoop } from "@mafold/harness"

const clock = definePlugin({
  id: "clock",
  setup(api) {
    api.prompt("You can tell the time with the `now` tool.")
    api.tool(
      { name: "now", description: "The current time, ISO 8601", parameters: { type: "object", properties: {} } },
      async () => new Date().toISOString(),
    )
  },
})

const audit = definePlugin({
  id: "audit",
  setup(api) {
    api.on("tools/execute", async (call, next) => {
      const started = Date.now()
      const reply = await next(call)
      api.ctx.log(`${call.name} took ${Date.now() - started} ms`)
      return reply
    })
  },
})

export default harness({ plugins: [clock, audit], loop: defaultLoop })
