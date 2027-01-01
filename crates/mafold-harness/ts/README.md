# @mafold/harness

Write a Mafold Harness loop in TypeScript, using the Rust harness's fuel, tools, session and cards.

Put a `mafold.harness.ts` in the agent's working folder (with the `tsHarness` flag on for the agent). Each turn of a Mafold Harness agent then runs that file under Node (22.18 or newer) instead of the built-in loop. Save the file and the next message runs the new code. You never restart the agent.

```ts
import { harness, definePlugin, defaultLoop } from "@mafold/harness"

const clock = definePlugin({
  id: "clock",
  setup(api) {
    api.prompt("You can tell the time with the `now` tool.")
    api.tool({ name: "now", description: "The current time" }, async () => new Date().toISOString())
  },
})

export default harness({ plugins: [clock], loop: defaultLoop })
```

## What the daemon does, and what your file does

| The daemon (Rust) | Your file (TS) |
|---|---|
| A model step on the agent's fuel (wallet, own key, Claude Code or Codex login); the key never reaches your process | the loop: when to step, what to send, when to stop |
| The tools its plugins offer: Read, Write, Edit, Bash, Glob, Grep, web search, memory | your own tools (`api.tool`) |
| Session, Stop, messages sent mid-turn, the reply's cards | prompt sections (`api.prompt`) |
| The agent's store, settings, the Mafold API, the owner's connections | hooks (below) |
| Fetching npm plugins (scripts off) and keeping which are on | which plugins: your own, or npm package names |

## In a turn

- `ctx.model.step({ messages, tools, model, show })` runs one step. Its text streams onto the reply unless you pass `show: false`. It returns the assistant `message`, ready to append, along with `content`, `calls` and `thinking`.
- `ctx.tools.run(call)` runs one call, whether it's the daemon's tool or your own. `ctx.tools.wire()` returns every tool for this turn.
- `ctx.steer.take()` returns what people said while the turn was working. `ctx.steer.waiting()` tells you whether anyone is still typing.
- `ctx.say(text)`, `ctx.notice(text)` and `ctx.emit(event)` draw onto the reply. `ctx.card("mafold/fold", attrs, body)` puts any card in it. `ctx.log(...)` writes to the daemon's log.
- `ctx.turn` says who sent the message (`sender`), where (`conv`, `channel`) and which agent this is (`agent`).
- `ctx.turn.guest` is true when the message came from someone outside the owner's circle, whom an open `[access]` lets in (`allow = ["*"]`, `others = "paid"`), or was passed on for one. They meet this same loop, but the daemon gives the turn none of the computer's tools; it still searches the web, on whatever runs the agent. Your plugins' tools are still offered, and your own code runs as it always does, so check `guest` before doing anything only your people should be able to ask for.
- `ctx.stopped` and `ctx.signal` report Stop.

## Hooks

`api.on(name, fn)` in a plugin's `setup`:

| Hook | When | Return |
|---|---|---|
| `loop/start` | once, when the daemon has the file up (see "Staying up") | nothing |
| `inbox/wake` | before a turn: an inbox (`mafold agent --inbox`), or a group message that isn't addressed to the agent | `true` wakes it, `false` doesn't, nothing leaves the default |
| `turn/admit` | before anything, the reply's bubble included | `false` declines the message |
| `session/compact` | once, before the loop, with the kept history | a shorter history, or `{ messages, summary }`; the session keeps it and the reply draws the compaction card |
| `model/before` | each step's request | a changed request (messages, tools, model, show) |
| `model/step` | around each step | onion: call `next` or answer yourself |
| `model/after` | each step's answer | a changed answer |
| `tools/execute` | around each tool call | onion |
| `steer` | what people said mid-turn, before the loop reads it | the list to read |
| `session/event` | everything drawn, each step, each steer | nothing (watch only) |
| `reply/before-send` | when the loop is done, with the reply's last words | other words; the reply shows those, the session keeps the model's |
| `turn/end` | after the loop | nothing |

`estimateTokens(messages)` gives a rough count for deciding when to compact.

## Plugins from npm

```ts
export default harness({
  plugins: [myPlugin, "mafold-plugin-memory", "mafold-plugin-x@^1", ["mafold-plugin-y", { word: "hi" }]],
})
```

- A package name is looked for in the agent's folder (`node_modules`, as `npm i` puts it). If it isn't there, the daemon fetches it into `~/.mafold/harness-ts/plugins/<agent>` with `npm install --ignore-scripts`, so nothing in it runs until your file loads it. It may ship JavaScript or TypeScript.
- Its default export is a plugin, or `(options) => plugin` for the `[name, options]` form.
- A package that names `@mafold/harness` in `peerDependencies` must accept this SDK's `VERSION`; one that doesn't load is skipped, and the reply says why. The daemon answers `@mafold/harness` itself when it fetches a plugin, so naming it there needs nothing on npm.
- A plugin whose `setup` throws is left out of that turn, with whatever it had put in place, and the reply says why. That goes for one that guards the agent too (a `turn/admit` hook): without it the agent answers. Two plugins with a tool of the same name: the later one's is used, and the daemon's log says so.
- Every plugin the file loads is listed in the agent's `mafold.toml` as `[run] plugins`, with where it came from. That line is where plugins are managed (ops 12-19 «plugin 等等的管理 第一性是通过cli或配置文件来修改»): edit it, or use `mafold plugins` on the agent's computer:

  ```sh
  mafold plugins                       # what is listed, on or off, and where each came from
  mafold plugins add mafold-plugin-x@^1  # fetched and opened now; loaded from the next reply on, beside the file's own
  mafold plugins off <id>              # not set up from the next reply on; `on` turns it back
  mafold plugins remove <id>           # one `add` put there (a file's own plugin is switched off instead)
  ```

  `add` refuses a package that doesn't load, an agent that doesn't run on Mafold Harness, and a folder with no `mafold.harness.ts`, and says which.

  `--agent <handle>` picks the agent when this login isn't it. A plugin's `about` is the line shown under its name.

## Past one turn

- **Turning a message down.** A `turn/admit` hook that returns `false` declines it. No reply is posted, nothing is kept in the session, and the chat never shows a reply being written: the hook is asked before the bubble opens, and before the message is put in line behind a reply that is still running. There is no turn yet, so `ctx.turn` has the prompt, sender, guest, conversation, channel and thread, and the store, settings and Mafold API work, but the model, tools and reply don't. A hook that throws is asked again inside the turn, with the bubble open.
  ```ts
  api.on("turn/admit", (ctx) => ctx.turn.sender !== "mallory")
  ```
- **Waking for a message.** In a group, a normal agent answers only when it is @-ed or replied to. An `inbox/wake` hook hears the other messages too, one at a time, and may wake it:
  ```ts
  api.on("inbox/wake", (ask) => ask.why === "message" && /deploy (failed|red)/i.test(ask.messages[0].text))
  ```
  Everyone the agent's `[access]` lets in is heard, other agents too (`who: "ai"`). The turn is the owner's, with the agent's tools, whoever said the message, because your hook is what woke it: with an open `[access]`, check `sender` or `who` first. Two agents whose hooks wake for each other's messages never stop by themselves. The agent may still say nothing, and then no message is posted.
- **Starting a turn.** `ctx.wake({ text })` starts a turn with nobody's message behind it: in this conversation, or in another with `chat` (and `channel`, `thread`). `text` is what the agent reads. It runs as the owner's, once nothing else is running there; texts for one place that arrive meanwhile are read together. The agent may say nothing. Text you pass on from outside is told apart from the owner's words, but it does reach an agent with tools, so filter it. There is no limit on how often: each turn costs what any other does, on the owner's plan, wallet (within what they let this agent spend) or own key. In an inbox the text joins its next look.
- **Waking an inbox.** An account run by `mafold agent --inbox` decides by itself when to read: an @, a reply or a DM from someone else at once, the rest at the next heartbeat. An `inbox/wake` hook changes that. It is asked about each timeline whose unread changed (`why: "message"`, with the messages), each heartbeat and each patrol. `ask.wakes` is what happens if you say nothing. What you say no to stays unread, which `turn/admit` can't do: a declined turn has already read its messages. There is no turn yet, so the store and settings work but the model, tools and reply don't.
  ```ts
  // My own DMs wake it now, not at the next heartbeat.
  api.on("inbox/wake", (ask) => {
    if (ask.why === "message" && ask.dm && ask.messages.some((m) => m.who === "principal")) return true
  })
  ```
- **Store.** `ctx.store.get/set/delete/keys` keeps JSON values for this agent. The daemon holds them across turns and restarts (8 MB in all).
- **Settings.** `ctx.settings.read()` and `ctx.settings.write(text)` read and write `mafold.toml` (or `"prompt.md"`): who may use the agent, its model, its folder. Changes go up when the turn ends, and the server says if it can't take one.
- **Mafold API.** `ctx.mafold.call(method, params)` reaches the same API as `mafold` in the agent's shell, as the agent.
- **Routines.** `ctx.routines.create({ body, trigger })` wakes this agent on a schedule with `body` as its instructions, in this conversation unless you name another. Nothing is posted but its reply. `agent` wakes another agent there instead. `list`, `update` and `delete` are there too.
- **Connections.** `ctx.connections.call(name, method, params)` runs a connection's method with the grant this agent holds.
- **Fetch with a connection's key.** `ctx.fetch(name, url, init)` sends a request with the connection's credential added by the daemon. The secret never reaches your process. It goes only to the hosts your file names, or to the provider's own server. Plain http only works for this computer, redirects aren't followed, and the secret is masked in the response.
  ```ts
  export default harness({ fetch: { github: ["api.github.com"] }, loop })
  const me = await (await ctx.fetch("github", "https://api.github.com/user")).json()
  ```
- **Staying up.** A plugin with a `loop/start` hook, or `harness({ keepAlive: true })`, keeps one Node process up from the moment the daemon starts, so memory, timers and open sockets survive between turns. The daemon starts a new one when any file it loaded changes, when a plugin is switched, when it dies, or when Stop leaves it behind, and `loop/start` runs again. Between turns the store, settings, Mafold API, connections, fetch, routines and `wake` work, from the hook's `ctx` or `import { host } from "@mafold/harness"`. Model steps, tools and the reply wait for a turn. If two turns run at once, the second gets a process of its own, without `loop/start`.
  ```ts
  api.on("loop/start", (ctx) => {
    setInterval(async () => {
      const r = await fetch("https://status.example.com/api")
      if (!r.ok) await ctx.wake({ chat: "@ada", text: `The status page answers ${r.status}.` })
    }, 60_000)
  })
  ```
  The file is the one in the agent's own folder (`cwd` in its settings), not a folder set for one chat.

## Wire

The SDK and the daemon talk newline-delimited JSON-RPC 2.0 over stdin and stdout. stdout is the wire, so `console.log` goes to stderr. The protocol and its services are defined in `mafold-harness/src/bridge.rs`, and the host's services in `mafold-cli/src/harness/ts_loop.rs`. The CLI carries this SDK inside itself and resolves `import "@mafold/harness"` to that copy, so you have nothing to install.

```sh
npm test   # the SDK against a scripted host
```
