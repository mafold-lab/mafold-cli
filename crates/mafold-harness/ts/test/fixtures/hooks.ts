// Every hook a plugin has, at once (ops 12-19 «Both, one go»).
import { harness, definePlugin, estimateTokens } from "@mafold/harness"

const seen: string[] = []

const all = definePlugin({
  id: "all-hooks",
  about: "Uses every hook",
  setup(api) {
    api.on("session/compact", (history) => {
      if (estimateTokens(history) < 10) return
      return { messages: [{ role: "user", content: "(earlier: they talked about the sea)" }], summary: "they talked about the sea" }
    })
    api.on("model/before", (req) => ({ ...req, model: "small" }))
    api.on("model/after", (res) => ({ ...res, content: res.content.toUpperCase() }))
    api.on("steer", (said) => said.filter((s) => s !== "ignore me"))
    api.on("session/event", (e) => { seen.push(e.type) })
    api.on("reply/before-send", (text) => `${text} (signed)`)
    api.on("turn/end", (ctx) => { ctx.log(`events: ${seen.join(",")}`) })
  },
})

export default harness({ plugins: [all] })
