// Everything past one turn: admit, a card, the store, fetch with a
// connection, routines — and a counter that only survives when kept alive.
import { harness, definePlugin } from "@mafold/harness"

let turns = 0

const outside = definePlugin({
  id: "outside",
  setup(api) {
    api.on("turn/admit", (ctx) => ctx.turn.sender !== "mallory")
  },
})

export default harness({
  plugins: [outside],
  keepAlive: true,
  fetch: { github: ["api.github.com"] },
  async loop(ctx) {
    turns++
    await ctx.store.set("seen", turns)
    const r = await ctx.fetch("github", "https://api.github.com/user", { headers: { accept: "application/json" } })
    const me = await r.json()
    await ctx.routines.create({ body: "@ada:bot daily", trigger: { kind: "schedule", start: "2026-12-18T00:00:00Z", tz: "UTC", freq: { every: "daily" } } })
    ctx.card("mafold/fold", {}, `row|Turn|${turns}\nhello ${me.login}`)
    return [...ctx.messages, { role: "assistant", content: `turn ${turns}` }]
  },
})
