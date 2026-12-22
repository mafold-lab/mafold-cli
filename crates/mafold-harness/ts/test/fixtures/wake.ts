import { harness, definePlugin } from "@mafold/harness"

const doorman = definePlugin({
  id: "doorman",
  setup(api) {
    api.on("inbox/wake", (ask) => {
      if (ask.why === "message" && ask.dm && ask.messages.some((m) => m.who === "principal")) return true
      if (ask.why === "message" && ask.messages.every((m) => m.text === "spam")) return false
    })
    api.on("inbox/wake", async (ask, ctx) => {
      if (ask.why !== "heartbeat") return
      const n = (await ctx.store.get<number>("beats")) ?? 0
      if (n >= 2) return false
      await ctx.store.set("beats", n + 1)
    })
    api.on("inbox/wake", async (ask, ctx) => {
      if (ask.why !== "message") return
      if (ask.messages[0].text === "boom") throw new Error("boom")
      if (ask.messages[0].text === "think") await ctx.model.step({})
    })
  },
})

export default harness({ plugins: [doorman] })
