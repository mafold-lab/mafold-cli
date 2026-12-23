// A gate: mallory is turned down, "think" needs the model to be judged.
import { harness, definePlugin } from "@mafold/harness"

const gate = definePlugin({
  id: "gate",
  setup(api) {
    api.on("turn/admit", async (ctx) => {
      if (ctx.turn.sender === "think") await ctx.model.step({ messages: [] })
      return ctx.turn.sender !== "mallory"
    })
  },
})

export default harness({
  plugins: [gate],
  async loop(ctx) {
    return ctx.messages
  },
})
