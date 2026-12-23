import { harness, definePlugin, host } from "@mafold/harness"

const ticker = definePlugin({
  id: "ticker",
  setup(api) {
    api.on("loop/start", () => {
      throw new Error("one that breaks")
    })
    api.on("loop/start", (ctx) => {
      setTimeout(async () => {
        await ctx.wake({ chat: "c1", channel: "ch", text: "tick" })
        await host.wake({ chat: "", text: "x" }).catch((e) => host.log(e.message))
        await ctx.wake({ chat: "c1", text: " " }).catch((e) => host.log(e.message))
        await ctx.wake({ chat: "refused", text: "x" }).catch((e) => host.log(e.message))
      }, 20)
    })
  },
})

export default harness({ plugins: [ticker] })
