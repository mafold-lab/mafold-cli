import { harness } from "@mafold/harness"

export default harness({
  async loop(ctx) {
    await ctx.wake({ text: "a" })
    await ctx.wake({ chat: "@bob", text: "b" })
    await ctx.wake({ text: "old" }).catch((e) => ctx.log(e.message))
  },
})
