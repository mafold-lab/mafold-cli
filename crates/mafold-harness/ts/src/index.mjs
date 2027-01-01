// @mafold/harness — a Mafold Harness loop written in TypeScript, on the
// Rust harness's parts (ops 12-17 «他要能够通过ts来拼一个完整的harness 能借力原本
// rust基建的»).
//
// The file an agent's working folder holds (`mafold.harness.ts`) runs under
// the daemon. Everything heavy is the daemon's: the model step on the
// agent's fuel (wallet, own key, Claude Code or Codex login — the key never
// reaches this process), the tools its plugins offer, the session, Stop,
// what people say mid-turn, and the cards the reply is drawn as. What this
// file decides is the loop, its own prompt sections, its own tools, the
// hooks around steps and tools, and whether to take a message at all.
//
// What reaches past one turn is the daemon's too (ops 12-17 «Outside the
// turn中间基本都是需要能做到的»): the agent's store, its settings, the server's
// API (routines among it), its owner's connections — `fetch` with a
// connection's credential added by the daemon, only to the hosts this file
// names. A loop that says `keepAlive`, or has a plugin with a `loop/start`
// hook, is up as long as the daemon is and may use them of its own accord,
// from a timer — and start a turn itself with `wake` (ops 12-23 «先补口子»).
//
// Wire: newline-delimited JSON-RPC 2.0 on stdin/stdout (mafold-harness
// `bridge.rs`). stdout is the wire, so `console.log` goes to stderr.
//
// Plugins come from this file or from npm (ops 12-19 «Both, one go»): a
// name in `plugins` is found in the agent's folder, else fetched by the
// daemon into its own folder for this agent (`npm install --ignore-scripts`),
// checked against this SDK's version, and switched on or off by the agent's
// settings (`[run] plugins` in mafold.toml — the file itself, or `mafold
// plugins`, which may also add an npm plugin this file doesn't name).
//
// Plain JavaScript with types beside it (index.d.ts): the CLI carries this
// file inside itself and hands it to `import "@mafold/harness"`, so the SDK
// is always the one that speaks this CLI's protocol, with nothing to install.

import { createInterface } from "node:readline";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve as resolvePath } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

/** The wire's version this SDK speaks. */
export const PROTOCOL = 1;
/** This SDK's version: what a plugin's `peerDependencies["@mafold/harness"]` is checked against. */
export const VERSION = "0.2.1";
/** Error code of a request cut short by Stop. */
export const STOPPED = -32001;

// ── wire ────────────────────────────────────────────────────────────────────

let out = (line) => process.stdout.write(line + "\n");
const pending = new Map();
const listening = new Map();
let nextId = 1;
let onTurn = null;
let onStop = null;
let onWake = null;
let onAsk = null;
let onLoopStart = null;

function send(msg) {
  out(JSON.stringify({ jsonrpc: "2.0", ...msg }));
}

function request(method, params) {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    pending.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

function notify(method, params) {
  send({ method, params });
}

class HostError extends Error {
  constructor(e) {
    super(e?.message ?? "the host refused");
    this.code = e?.code;
    this.data = e?.data;
  }
  get stopped() {
    return this.code === STOPPED;
  }
}
export { HostError };

function receive(line) {
  if (!line.trim()) return;
  let msg;
  try {
    msg = JSON.parse(line);
  } catch {
    return;
  }
  if (msg.method === "turn.start") return onTurn?.(msg.id, msg.params);
  if (msg.method === "turn.stop") return onStop?.();
  if (msg.method === "wake.ask") return onWake?.(msg.id, msg.params ?? {});
  if (msg.method === "turn.ask") return onAsk?.(msg.id, msg.params ?? {});
  if (msg.method === "loop.start") return onLoopStart?.(msg.id, msg.params ?? {});
  if (msg.method === "model.event") return listening.get(msg.params?.step)?.(msg.params);
  const waiting = pending.get(msg.id);
  if (!waiting) return;
  pending.delete(msg.id);
  if (msg.error) waiting.reject(new HostError(msg.error));
  else waiting.resolve(msg.result);
}

let listeningToHost = false;
function listen(keep) {
  if (listeningToHost) return;
  listeningToHost = true;
  // stdout is the wire: anything a loop prints goes to the daemon's log.
  console.log = console.info = console.debug = (...a) => console.error(...a);
  const rl = createInterface({ input: process.stdin });
  rl.on("line", receive);
  rl.on("close", () => process.exit(0));
  // Who we are: whether to keep this process between turns, and the files
  // it loaded — the daemon starts a new one when any of them changes.
  const sources = [...(globalThis.__mafoldSources ?? [])].map((u) => {
    try {
      return fileURLToPath(u);
    } catch {
      return null;
    }
  });
  notify("hello", { protocol: PROTOCOL, keep: !!keep, sources: sources.filter(Boolean) });
}

/** For tests: speak the wire through `write` and feed it with the returned function. */
export function _wire(write) {
  out = write;
  return receive;
}

// ── what reaches past one turn ──────────────────────────────────────────────

const fetchHosts = {};

function attr(v) {
  return String(v).replaceAll("\\", "\\\\").replaceAll('"', '\\"').replaceAll("\n", " ");
}

class FetchResponse {
  constructor(r) {
    this.status = r.status;
    this.ok = r.status >= 200 && r.status < 300;
    this.headers = r.headers ?? {};
    this._text = r.body;
    this._b64 = r.body_base64;
  }
  async text() {
    return this._text ?? Buffer.from(this._b64 ?? "", "base64").toString("utf8");
  }
  async json() {
    return JSON.parse(await this.text());
  }
  async bytes() {
    return this._b64 !== undefined ? new Uint8Array(Buffer.from(this._b64, "base64")) : new TextEncoder().encode(this._text ?? "");
  }
}

/**
 * What the daemon keeps for this agent beyond one turn. Usable in a turn
 * (`ctx.store`, …) and, in a loop kept alive, between turns.
 */
export const host = {
  /** The agent's own store: JSON values by key, kept by the daemon across turns and restarts. */
  store: {
    async get(key) {
      return (await request("store.get", { key })).value ?? undefined;
    },
    async set(key, value) {
      await request("store.set", { key, value: value === undefined ? null : value });
    },
    async delete(key) {
      await request("store.set", { key, value: null });
    },
    async keys(prefix = "") {
      return (await request("store.keys", { prefix })).keys ?? [];
    },
  },
  /**
   * The agent's settings files (`mafold.toml`, `prompt.md`) as this computer
   * keeps them: who may use it, its model, its folder, its prompt. Written
   * here, they go up when the turn ends; the server says if it can't take one.
   */
  settings: {
    async read(file = "mafold.toml") {
      return (await request("settings.read", { file })).text ?? null;
    },
    async write(text, file = "mafold.toml") {
      await request("settings.write", { file, text });
    },
  },
  /** The Mafold API as this agent (the same as `mafold` in its shell). */
  mafold: {
    call(method, params = {}) {
      return request("mafold.call", { method, params });
    },
  },
  /** The owner's connections, with the grant this agent holds — the secret never comes here. */
  connections: {
    call(name, method, params = {}) {
      return request("connections.call", { name, method, params });
    },
  },
  /**
   * One HTTP request with connection `name`'s credential on it, added by the
   * daemon. Only to the hosts this file allows for it
   * (`harness({ fetch: { name: ["api.example.com"] } })`) or its provider's
   * own server; https only; redirects not followed; the secret masked in
   * what comes back.
   */
  async fetch(name, url, init = {}) {
    let body = init.body;
    let body_base64;
    if (body instanceof Uint8Array || body instanceof ArrayBuffer) {
      body_base64 = Buffer.from(body instanceof ArrayBuffer ? new Uint8Array(body) : body).toString("base64");
      body = undefined;
    } else if (body !== undefined && typeof body !== "string") {
      body = JSON.stringify(body);
    }
    const headers = init.headers instanceof Headers ? Object.fromEntries(init.headers) : { ...(init.headers ?? {}) };
    const r = await request("connections.fetch", {
      name,
      request: { url: String(url), method: init.method ?? "GET", headers, body, body_base64, hosts: fetchHosts[name] ?? [], auth: init.auth },
    });
    return new FetchResponse(r);
  },
  /** Routines: an agent woken on a schedule, on `body`, in a conversation. This agent unless `agent` names another. */
  routines: {
    create({ conversation, channel, title, body, trigger, owner, agent } = {}) {
      return request("mafold.call", {
        method: "createRoutine",
        params: { conversation_id: conversation, channel_id: channel ?? undefined, title, body, trigger, owner, agent },
      });
    },
    async list(conversation) {
      return (await request("mafold.call", { method: "listRoutines", params: { conversation_id: conversation } })).items ?? [];
    },
    update(id, changes = {}) {
      return request("mafold.call", { method: "updateRoutine", params: { id, ...changes } });
    },
    delete(id) {
      return request("mafold.call", { method: "deleteRoutine", params: { id } });
    },
  },
  /**
   * Start a turn of this agent in a conversation, with nobody's message
   * behind it: `text` is what the agent reads. Answers once the daemon has
   * taken it; the turn runs when nothing else does there. The agent may
   * decide there is nothing to say, and then no message is posted.
   */
  async wake({ chat, channel, thread, text } = {}) {
    if (!chat) throw new Error("wake needs a chat (its id, or @username)");
    if (!String(text ?? "").trim()) throw new Error("wake needs text: what the agent should know");
    try {
      await request("wake", { chat, channel: channel ?? undefined, thread: thread ?? undefined, text: String(text) });
    } catch (e) {
      if (e?.code === -32601) throw new Error("this mafold can't start a turn for a plugin; update it");
      throw e;
    }
  },
  log(...a) {
    notify("log", { text: a.map((x) => (typeof x === "string" ? x : JSON.stringify(x))).join(" ") });
  },
};

// ── plugins ─────────────────────────────────────────────────────────────────

/**
 * A plugin: what it adds to a turn — prompt sections, tools, hooks. `setup`
 * runs at the start of every turn, so a plugin may keep per-turn state in
 * its closure.
 */
export function definePlugin(plugin) {
  if (!plugin?.id || typeof plugin.setup !== "function") throw new Error("definePlugin needs { id, setup(api) }");
  return plugin;
}

/** Whether `version` is in the npm range `range` (`^0.2`, `>=0.1 <1`, `1.x || 2.x`). */
export function satisfies(version, range) {
  const parse = (v) => {
    const m = /^v?(\d+)(?:\.(\d+|x|\*))?(?:\.(\d+|x|\*))?/.exec(String(v).trim());
    return m && [m[1], m[2], m[3]].map((p) => (p === undefined || p === "x" || p === "*" ? null : Number(p)));
  };
  const cmp = (a, b) => {
    for (let i = 0; i < 3; i++) if ((a[i] ?? 0) !== (b[i] ?? 0)) return (a[i] ?? 0) < (b[i] ?? 0) ? -1 : 1;
    return 0;
  };
  const v = parse(version)?.map((x) => x ?? 0);
  if (!v) return false;
  return String(range)
    .split("||")
    .some((part) =>
      part
        .trim()
        .split(/\s+/)
        .filter(Boolean)
        .every((c) => {
          if (c === "*" || c === "x") return true;
          const [, op = "", rest] = /^(\^|~|>=|<=|>|<|=)?(.*)$/.exec(c);
          const r = parse(rest);
          if (!r) return false;
          const lo = r.map((x) => x ?? 0);
          const same = (n) => v.slice(0, n).every((x, j) => x === lo[j]);
          switch (op) {
            case ">=": return cmp(v, lo) >= 0;
            case ">": return cmp(v, lo) > 0;
            case "<=": return cmp(v, lo) <= 0;
            case "<": return cmp(v, lo) < 0;
            // ^1.2.3 keeps the major; ^0.2.3 the minor too; ^0.0.3 all three.
            case "^": return cmp(v, lo) >= 0 && same(r[0] !== 0 || r[1] === null ? 1 : r[1] !== 0 || r[2] === null ? 2 : 3);
            case "~": return cmp(v, lo) >= 0 && same(r[1] === null ? 1 : 2);
            default: return r.every((x, j) => x === null || x === v[j]);
          }
        }),
    );
}

const NPM_NAME = /^(@[a-z0-9][a-z0-9._~-]*\/)?[a-z0-9][a-z0-9._~-]*$/;

/** `"@a/b@^1"` → `["@a/b", "^1"]`. */
function splitSpec(spec) {
  const at = spec.indexOf("@", 1);
  return at > 0 ? [spec.slice(0, at), spec.slice(at + 1)] : [spec, ""];
}

/** `node_modules/<name>/package.json` in `from` or a folder above it. */
function findPackage(name, from) {
  for (let dir = resolvePath(from); ; dir = dirname(dir)) {
    const pkg = join(dir, "node_modules", name, "package.json");
    if (existsSync(pkg)) return pkg;
    if (dirname(dir) === dir) return null;
  }
}

/** The file `import "<name>"` would load: its `exports` (import, node, default), else `module`, `main`. */
function entryOf(pkgPath, pkg) {
  let e = pkg.exports;
  if (e && typeof e === "object" && !Array.isArray(e) && "." in e) e = e["."];
  const pick = (x) => (typeof x === "string" ? x : x && typeof x === "object" ? pick(x.import ?? x.node ?? x.default) : undefined);
  return join(dirname(pkgPath), pick(e) ?? pkg.module ?? pkg.main ?? "index.js");
}

const fromNpm = new Map();

/**
 * One entry of `plugins`, ready to set up: a plugin written here, or one
 * named by its npm package — found in the agent's folder, in what the daemon
 * fetched for this agent, or fetched now. Kept for the life of the process.
 */
async function loadPlugin(entry, ctx) {
  if (entry && typeof entry === "object" && !Array.isArray(entry)) return { plugin: entry, from: "harness file" };
  const [spec, options] = Array.isArray(entry) ? entry : [entry, undefined];
  if (typeof spec !== "string") throw new Error("a plugin is definePlugin({…}), a package name, or [name, options]");
  const key = JSON.stringify([spec, options ?? null]);
  if (fromNpm.has(key)) return fromNpm.get(key);
  let pkgPath = packageAt(spec, [process.cwd(), ctx.turn.plugins_dir]);
  if (!pkgPath) {
    if (!ctx.services.includes("plugins.install")) throw new Error(`it isn't installed in ${process.cwd()} (npm i ${spec})`);
    const r = await request("plugins.install", { spec });
    pkgPath = join(r.dir, "node_modules", splitSpec(spec)[0], "package.json");
  }
  const loaded = await openPackage(pkgPath, options);
  fromNpm.set(key, loaded);
  return loaded;
}

/** The `package.json` of the package `spec` names, in the first of `dirs` that has one that fits. */
function packageAt(spec, dirs) {
  const [name, wanted] = splitSpec(spec);
  if (!NPM_NAME.test(name)) throw new Error(`"${spec}" isn't an npm package name`);
  // A range is checked; a tag (`latest`, `next`) takes what is there.
  const fits = (p) => !wanted || !/^[\d^~<>=*]/.test(wanted) || satisfies(JSON.parse(readFileSync(p, "utf8")).version ?? "0", wanted);
  return dirs.filter(Boolean).map((d) => findPackage(name, d)).find((p) => p && fits(p));
}

/** A package on disk as the plugin it exports, if this SDK can run it. */
async function openPackage(pkgPath, options) {
  const pkg = JSON.parse(readFileSync(pkgPath, "utf8"));
  const name = pkg.name ?? pkgPath;
  const range = pkg.peerDependencies?.["@mafold/harness"];
  if (range && !satisfies(VERSION, range)) throw new Error(`${name}@${pkg.version} needs @mafold/harness ${range}, and this mafold carries ${VERSION}`);
  if ((pkg.mafold?.protocol ?? 0) > PROTOCOL) throw new Error(`${name}@${pkg.version} speaks protocol ${pkg.mafold.protocol}; update mafold for it`);
  const mod = await import(pathToFileURL(entryOf(pkgPath, pkg)).href);
  let plugin = mod.default ?? mod.plugin;
  if (typeof plugin === "function" && typeof plugin.setup !== "function") plugin = await plugin(options ?? {});
  if (!plugin?.id || typeof plugin.setup !== "function") throw new Error(`${name} exports no plugin (definePlugin({ id, setup }))`);
  return { plugin, from: `${name}@${pkg.version ?? "?"}`, about: pkg.description };
}

/**
 * For `mafold plugins add`: what a turn would load for `spec` from `dirs`,
 * without setting it up. `{ missing: true }` when none of them has it.
 */
export async function _probe(spec, dirs) {
  try {
    const at = packageAt(spec, dirs);
    if (!at) return { missing: true };
    const { plugin, from } = await openPackage(at);
    return { id: plugin.id, from };
  } catch (e) {
    return { error: e?.message ?? String(e) };
  }
}

function nameOf(entry) {
  if (Array.isArray(entry)) return String(entry[0]);
  return typeof entry === "string" ? entry : entry?.id ?? "?";
}

/**
 * Tell the daemon what this file loads, and hear which are switched off
 * (`[run] plugins` in the agent's mafold.toml). A host that doesn't keep the
 * list: all on.
 */
async function switchedOn(ctx, rows) {
  if (!ctx.services.includes("plugins.report")) return {};
  try {
    const r = await request("plugins.report", { plugins: rows });
    return r?.on ?? {};
  } catch (e) {
    host.log(`plugins.report: ${e?.message ?? e}`);
    return {};
  }
}

/** A rough token count (4 characters each), for deciding when to compact. */
export function estimateTokens(messages) {
  let n = 0;
  for (const m of messages ?? []) n += (typeof m.content === "string" ? m.content : JSON.stringify(m.content ?? "")).length + 16;
  return Math.ceil(n / 4);
}

/** Onion middleware: each hook gets the value and `next`, the rest of the chain. */
function chain(hooks, last) {
  return hooks.reduceRight((next, hook) => (value) => hook(value, next), last);
}

// ── the turn ────────────────────────────────────────────────────────────────

function textOf(content) {
  if (typeof content === "string") return content;
  if (content === undefined) return "";
  return JSON.stringify(content);
}

async function buildCtx(params, stop) {
  const turn = params.turn ?? {};
  const sections = [];
  const local = new Map();
  const hooks = {
    "loop/start": [],
    "inbox/wake": [],
    "turn/admit": [],
    "session/compact": [],
    "model/before": [],
    "model/step": [],
    "model/after": [],
    "tools/execute": [],
    steer: [],
    "session/event": [],
    "reply/before-send": [],
    "turn/end": [],
  };
  // The reply's last words, as long as nothing was drawn after them — what
  // `reply/before-send` may change.
  let tail = "";
  const observe = (event) => {
    for (const h of hooks["session/event"]) {
      try {
        const r = h(event, ctx);
        if (r && typeof r.catch === "function") r.catch((e) => host.log(`session/event: ${e?.message ?? e}`));
      } catch (e) {
        host.log(`session/event: ${e?.message ?? e}`);
      }
    }
  };
  const out = (event) => {
    notify("emit", event);
    tail = event.type === "text" ? tail + (event.text ?? "") : event.type === "thinking" ? tail : "";
    observe(event);
  };

  const ctx = {
    turn,
    protocol: params.protocol,
    services: params.services ?? [],
    signal: stop.signal,
    get stopped() {
      return stop.signal.aborted;
    },
    /** The conversation as the model reads it: system, history, this turn's prompt. */
    messages: structuredClone(turn.messages ?? []),
    emit(event) {
      out(event);
    },
    say(text) {
      out({ type: "text", text });
    },
    notice(text) {
      out({ type: "notice", text });
    },
    /** Any card in the reply: `{% owner/slug attr="…" %}body{% /owner/slug %}`. */
    card(slug, attrs = {}, body) {
      if (!/^[a-z0-9_-]+\/[a-z0-9_.-]+$/i.test(slug)) throw new Error(`a card is owner/slug, not ${slug}`);
      const a = Object.entries(attrs)
        .filter(([, v]) => v !== undefined && v !== null)
        .map(([k, v]) => (typeof v === "string" ? ` ${k}="${attr(v)}"` : ` ${k}=${JSON.stringify(v)}`))
        .join("");
      const tag = body === undefined ? `{% ${slug}${a} /%}` : `{% ${slug}${a} %}\n${body}\n{% /${slug} %}`;
      out({ type: "text", text: `\n\n${tag}\n\n` });
      tail = "";
    },
    log: host.log,
    store: host.store,
    settings: host.settings,
    mafold: host.mafold,
    connections: host.connections,
    fetch: host.fetch,
    /** `host.wake`, here (and in this channel) unless you name another conversation. */
    wake: (w = {}) => host.wake(w.chat ? w : { chat: turn.conv, channel: turn.channel, ...w }),
    routines: {
      ...host.routines,
      create: (r = {}) => host.routines.create({ conversation: turn.conv, channel: turn.channel, ...r }),
      list: (conversation = turn.conv) => host.routines.list(conversation),
    },
    model: {
      /** One step on the agent's fuel. Text streams to the reply unless `show: false`. */
      async step(req = {}, onEvent) {
        const run = async (r) => {
          const id = nextId;
          if (onEvent) listening.set(id, onEvent);
          try {
            return await request("model.step", {
              messages: r.messages ?? ctx.messages,
              tools: r.tools ?? ctx.tools.wire(),
              model: r.model,
              show: r.show,
            });
          } finally {
            listening.delete(id);
          }
        };
        let r = { ...req, messages: req.messages ?? ctx.messages, tools: req.tools ?? ctx.tools.wire() };
        for (const h of hooks["model/before"]) r = (await h(r, ctx)) ?? r;
        let res = await chain(hooks["model/step"], run)(r);
        for (const h of hooks["model/after"]) res = (await h(res, r, ctx)) ?? res;
        if (r.show !== false && res?.content) tail = (res.thinking ? "" : tail) + res.content;
        observe({ type: "step", content: res?.content ?? "", calls: res?.calls ?? [], tokens: res?.tokens ?? 0, shown: r.show !== false });
        return res;
      },
    },
    tools: {
      /** Every tool this turn: the host's (its plugins') and this file's own. */
      wire() {
        return [
          ...(turn.tools ?? []),
          ...[...local.values()].map(({ spec }) => ({
            type: "function",
            function: { name: spec.name, description: spec.description ?? "", parameters: spec.parameters ?? { type: "object", properties: {} } },
          })),
        ];
      },
      has(name) {
        return local.has(name) || (turn.tools ?? []).some((t) => t.function?.name === name);
      },
      /** Run one call: this file's own tool, or the host's. Answers what the model reads. */
      run(call) {
        const run = async (c) => {
          const mine = local.get(c.name);
          if (!mine) {
            tail = "";
            observe({ type: "tool_call", id: c.id, name: c.name, input: c.arguments });
            const content = (await request("tools.run", { call: c })).content;
            observe({ type: "tool_result", id: c.id, text: textOf(content) });
            return content;
          }
          let args = c.arguments;
          if (typeof args === "string") {
            try {
              args = args.trim() ? JSON.parse(args) : {};
            } catch {
              return `The arguments for ${c.name} weren't JSON, so it didn't run.`;
            }
          }
          if (mine.spec.card !== false) out({ type: "tool_call", id: c.id, name: c.name, input: args ?? {} });
          let failed = false;
          let reply;
          try {
            reply = textOf(await mine.run(args ?? {}, ctx));
          } catch (e) {
            failed = true;
            reply = `${c.name} failed: ${e?.message ?? e}`;
          }
          if (mine.spec.card !== false) {
            out({ type: "tool_result", id: c.id, text: reply });
            out({ type: "tool_status", id: c.id, failed });
          }
          return reply;
        };
        return chain(hooks["tools/execute"], run)(c0(call));
      },
    },
    steer: {
      /** What people said while the turn worked — each a user message's content. */
      async take() {
        let said = (await request("steer.take", {})).messages ?? [];
        for (const h of hooks.steer) said = (await h(said, ctx)) ?? said;
        if (said.length) observe({ type: "steer", messages: said });
        return said;
      },
      async waiting() {
        if (!ctx.services.includes("steer.waiting")) return false;
        return (await request("steer.waiting", {})).waiting === true;
      },
    },
    on(event, fn) {
      (hooks[event] ??= []).push(fn);
    },
    _sections: sections,
    _local: local,
    _hooks: hooks,
    _tail: () => tail,
  };

  const api = {
    turn,
    ctx,
    prompt(text) {
      if (text && String(text).trim()) sections.push(String(text));
    },
    tool(spec, run) {
      if (!spec?.name || typeof run !== "function") throw new Error("api.tool needs ({ name, description, parameters }, run)");
      const had = local.get(spec.name);
      if (had && had.by !== by) host.log(`Plugins ${had.by} and ${by} both have a tool named ${spec.name}: ${by}'s is the one used`);
      local.set(spec.name, { spec, run, by });
    },
    on: ctx.on,
  };
  /**
   * One plugin's `setup`. What it had put in place when it threw comes out
   * again, so the turn runs as if the plugin weren't listed.
   */
  let by = "";
  const mount = async (plugin) => {
    by = plugin.id;
    const kept = { sections: sections.length, local: new Map(local), hooks: Object.fromEntries(Object.entries(hooks).map(([k, v]) => [k, v.length])) };
    try {
      await plugin.setup(api);
    } catch (e) {
      sections.length = kept.sections;
      local.clear();
      for (const [k, v] of kept.local) local.set(k, v);
      for (const k of Object.keys(hooks)) hooks[k].length = kept.hooks[k] ?? 0;
      throw e;
    }
  };
  return { ctx, mount };
}

function c0(call) {
  return { id: call.id, name: call.name, arguments: call.arguments ?? "{}" };
}

/**
 * The loop the built-in harness runs, in TypeScript: ask the model, run what
 * it calls, read what people said in between, until it answers.
 */
export async function defaultLoop(ctx) {
  const m = ctx.messages;
  for (;;) {
    if (ctx.stopped) break;
    for (const said of await ctx.steer.take()) m.push({ role: "user", content: said });
    const step = await ctx.model.step({ messages: m });
    m.push(step.message);
    if (!step.calls.length) {
      if (await ctx.steer.waiting()) continue;
      break;
    }
    for (const call of step.calls) {
      if (ctx.stopped) break;
      const content = await ctx.tools.run(call);
      m.push({ role: "tool", tool_call_id: call.id, content });
    }
  }
  return m;
}

/** Whether the `turn/admit` hooks take this message: each may say no (`false`). */
async function admitted(ctx) {
  for (const h of ctx._hooks["turn/admit"]) {
    if ((await h(ctx)) === false) return false;
  }
  return true;
}

/**
 * `inbox/wake`: each ask through every hook. A hook sees the answer so far
 * (`ask.wakes`) and says `true`, `false`, or nothing to leave it. One that
 * throws leaves it too: a broken plugin never makes the account deaf.
 */
async function wakes(ctx, asks) {
  const out = [];
  for (const asked of asks) {
    const ask = { ...asked };
    for (const h of ctx._hooks["inbox/wake"]) {
      try {
        const r = await h(ask, ctx);
        if (typeof r === "boolean") ask.wakes = r;
      } catch (e) {
        host.log(`inbox/wake: ${e?.message ?? e}`);
      }
    }
    out.push(ask.wakes === true);
  }
  return out;
}

/**
 * `session/compact`: the kept history (between the head — system and what
 * rides with it — and this turn's prompt) through each hook; a changed one
 * is what the turn reads and what is kept, and the reply says so.
 */
async function compact(ctx) {
  const hooks = ctx._hooks["session/compact"];
  if (!hooks.length) return;
  const m = ctx.messages;
  const from = Number.isInteger(ctx.turn.history_from) ? ctx.turn.history_from : m.findIndex((x) => x.role !== "system");
  if (from < 0 || m.length - 1 <= from) return;
  const before = m.slice(from, -1);
  let history = before;
  let summary;
  for (const h of hooks) {
    const r = await h(history, ctx);
    if (Array.isArray(r)) history = r;
    else if (r && Array.isArray(r.messages)) {
      history = r.messages;
      summary = r.summary ?? summary;
    }
  }
  if (history === before) return;
  ctx.messages = [...m.slice(0, from), ...history, m[m.length - 1]];
  ctx.emit({ type: "compacted", pre_tokens: estimateTokens(before), post_tokens: estimateTokens(history), summary });
}

/** `reply/before-send`: the reply's last words through each hook, changed in place. */
async function beforeSend(ctx) {
  const hooks = ctx._hooks["reply/before-send"];
  const said = ctx._tail();
  if (!hooks.length || !said.trim() || ctx.stopped) return;
  let text = said;
  for (const h of hooks) {
    const r = await h(text, ctx);
    if (typeof r === "string") text = r;
  }
  if (text === said) return;
  if (!ctx.services.includes("reply.rewrite")) return host.log("reply/before-send: this mafold can't change a reply's words");
  try {
    await request("reply.rewrite", { take: said, text });
  } catch (e) {
    host.log(`reply/before-send: ${e?.message ?? e}`);
  }
}

/**
 * The harness this file is: its plugins, its loop, whether it stays up
 * between turns, and the hosts each connection may be fetched from. Call it
 * once, at the top level (`export default harness({...})`); the daemon
 * starts the turns.
 */
export function harness(config = {}) {
  const plugins = config.plugins ?? [];
  const loop = config.loop ?? defaultLoop;
  for (const [name, hosts] of Object.entries(config.fetch ?? {})) fetchHosts[name] = [...hosts];
  /** Every plugin of this file and of the agent's settings, loaded and set up. Returns why any didn't start. */
  const setUp = async ({ ctx, mount }, say) => {
    const rows = [];
    for (const entry of plugins) {
      try {
        rows.push(await loadPlugin(entry, ctx));
      } catch (e) {
        say(`Plugin ${nameOf(entry)} didn't load: ${e?.message ?? e}`);
        rows.push({ failed: nameOf(entry) });
      }
    }
    // Added in the agent's settings (`mafold plugins add`): loaded beside
    // this file's own, unless the file already names the package.
    const named = new Set(plugins.map((e) => (typeof e === "object" && !Array.isArray(e) ? null : splitSpec(nameOf(e))[0])));
    for (const spec of ctx.turn.plugins_added ?? []) {
      if (named.has(splitSpec(spec)[0])) continue;
      try {
        rows.push({ ...(await loadPlugin(spec, ctx)), npm: spec });
      } catch (e) {
        say(`Plugin ${spec} didn't load: ${e?.message ?? e}`);
        rows.push({ failed: spec });
      }
    }
    const on = await switchedOn(
      ctx,
      rows.map((r) =>
        r.failed ? { id: r.failed, failed: true } : { id: r.plugin.id, from: r.from, about: r.plugin.about ?? r.about, npm: r.npm },
      ),
    );
    const broke = [];
    for (const r of rows) {
      if (!r.plugin || on[r.plugin.id] === false) continue;
      try {
        await mount(r.plugin);
      } catch (e) {
        if (e instanceof HostError && e.stopped) throw e;
        const why = `Plugin ${r.plugin.id} didn't start, so this ran without it: ${e?.message ?? e}`;
        say(why);
        broke.push(why);
      }
    }
    return broke;
  };
  /**
   * How many `hook`s there are, asked between turns. None because a plugin
   * didn't start isn't "none": the daemon remembers that answer until a file
   * changes, and the plugin may well start the next time.
   */
  const hooksOf = (built, hook, broke) => {
    const n = built.ctx._hooks[hook].length;
    if (!n && broke.length) throw new Error(broke[0]);
    return n;
  };
  // Before any turn: an inbox (`mafold agent --inbox`) asking whether to wake.
  // The plugins are set up as for a turn, but there is none: no model step, no
  // tools, no reply — the store, the settings and the rest of the host work.
  onWake = async (id, params) => {
    try {
      const built = await buildCtx(params, new AbortController());
      const broke = await setUp(built, host.log);
      const hooks = hooksOf(built, "inbox/wake", broke);
      send({ id, result: { hooks, wakes: hooks ? await wakes(built.ctx, params.asks ?? []) : [] } });
    } catch (e) {
      send({ id, error: { code: -32000, message: e?.message ?? String(e) } });
    }
  };
  // Before the reply's bubble opens: does the agent take this message? A
  // message turned down here never shows a bubble. A hook that fails is asked
  // again in the turn, where the model, the tools and the reply are.
  onAsk = async (id, params) => {
    try {
      const built = await buildCtx(params, new AbortController());
      const broke = await setUp(built, host.log);
      const hooks = hooksOf(built, "turn/admit", broke);
      let admit = null;
      try {
        if (hooks) admit = await admitted(built.ctx);
      } catch (e) {
        host.log(`turn/admit: ${e?.message ?? e}`);
      }
      send({ id, result: { hooks, admit } });
    } catch (e) {
      send({ id, error: { code: -32000, message: e?.message ?? String(e) } });
    }
  };
  // With the daemon, and again when it starts this file anew: once per
  // process, never beside another copy. What `loop/start` hooks set going
  // (timers, sockets) is what this process is then kept up for.
  onLoopStart = async (id, params) => {
    try {
      const built = await buildCtx(params, new AbortController());
      const broke = await setUp(built, host.log);
      const hooks = hooksOf(built, "loop/start", broke);
      for (const h of built.ctx._hooks["loop/start"]) {
        try {
          await h(built.ctx);
        } catch (e) {
          host.log(`loop/start: ${e?.message ?? e}`);
        }
      }
      send({ id, result: { hooks } });
    } catch (e) {
      send({ id, error: { code: -32000, message: e?.message ?? String(e) } });
    }
  };
  onTurn = async (id, params) => {
    const stop = new AbortController();
    onStop = () => stop.abort();
    let ctx;
    try {
      const built = await buildCtx(params, stop);
      ctx = built.ctx;
      await setUp(built, ctx.notice);
      // Taken before its bubble opened (`turn.ask`): not asked twice.
      if (!ctx.turn.admitted && !(await admitted(ctx))) return send({ id, result: { messages: ctx.messages, declined: true } });
      await compact(ctx);
      if (ctx._sections.length) {
        const sys = ctx.messages.find((x) => x.role === "system");
        const add = ctx._sections.join("\n\n");
        if (sys) sys.content = [textOf(sys.content), add].filter(Boolean).join("\n\n");
        else ctx.messages.unshift({ role: "system", content: add });
      }
      const messages = (await loop(ctx)) ?? ctx.messages;
      for (const h of ctx._hooks["turn/end"]) await h(ctx);
      await beforeSend(ctx);
      send({ id, result: { messages } });
    } catch (e) {
      if (e instanceof HostError && e.stopped) send({ id, result: { messages: ctx?.messages ?? [] } });
      else send({ id, result: { messages: ctx?.messages ?? [], error: e?.message ?? String(e) } });
    }
  };
  listen(config.keepAlive);
  return { plugins, loop };
}
