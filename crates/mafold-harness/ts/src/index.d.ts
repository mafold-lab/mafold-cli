// Types for @mafold/harness (index.mjs). The wire they describe is
// mafold-harness `bridge.rs`.

export declare const PROTOCOL: 1;
/** This SDK's version: a plugin's `peerDependencies["@mafold/harness"]` is checked against it. */
export declare const VERSION: string;
export declare const STOPPED: -32001;

/** A message as the model reads it (OpenAI chat format). */
export type Message = { role: "system" | "user" | "assistant" | "tool"; content?: unknown; [k: string]: unknown };

/** A tool as the model is offered it (OpenAI `tools` entry). */
export type WireTool = { type: "function"; function: { name: string; description: string; parameters: unknown } };

export type ToolCall = { id: string; name: string; arguments: string };

/** What the daemon hands the turn. */
export interface TurnFacts {
  prompt: string;
  /** System, kept history and this turn's prompt. */
  messages: Message[];
  /** The daemon's tools this turn (its plugins'): Read, Write, Edit, Bash, Glob, Grep, web search… */
  tools: WireTool[];
  model: string | null;
  bot: string;
  session: string;
  conv: string;
  draft: string;
  workdir: string;
  /** Who sent the message this turn answers (lowercased handle). */
  sender: string | null;
  /** Someone outside the owner's circle (an open `[access]`), or passed on for one: `tools` holds none of the computer's. */
  guest?: boolean;
  /** The forum channel it came in, or null for the main timeline. */
  channel: string | null;
  /** The thread it came in: the id of the message it hangs from, or null. */
  thread: string | null;
  /** The `turn/admit` hooks took it before its bubble opened, and aren't asked again. */
  admitted?: boolean;
  /** This agent's handle. */
  agent: string;
  /** Where `messages` stops being the head (system, and what rides with it) and the kept history starts. */
  history_from?: number;
  /** Where the daemon keeps the npm plugins it fetched for this agent. */
  plugins_dir?: string;
  /** npm plugins the agent's settings add and keep on (`mafold plugins add`), loaded beside this file's own. */
  plugins_added?: string[];
}

export interface StepRequest {
  messages?: Message[];
  tools?: WireTool[];
  model?: string;
  /** Stream the step's words and thinking onto the reply (default true). */
  show?: boolean;
}

export interface StepResult {
  /** The assistant message, ready to append — provider details kept. */
  message: Message;
  content: string;
  calls: ToolCall[];
  thinking: string;
  truncated: boolean;
  stop_reason: string | null;
  tokens: number;
  input_tokens: number;
}

export type StepEvent = { step: number; type: "text" | "thinking" | "restart"; text: string };

export type Event =
  | { type: "text" | "thinking" | "notice"; text: string }
  | { type: "tool_call"; id: string; name: string; input: unknown }
  | { type: "tool_result"; id: string; text: string }
  | { type: "tool_status"; id: string; failed: boolean }
  /** Drawn as the compaction card. */
  | { type: "compacted"; pre_tokens?: number; post_tokens?: number; summary?: string };

/** What `session/event` hears: everything the turn draws, plus its steps and what people said meanwhile. */
export type SessionEvent =
  | Event
  | { type: "step"; content: string; calls: ToolCall[]; tokens: number; shown: boolean }
  | { type: "steer"; messages: unknown[] };

export interface FetchInit {
  method?: string;
  headers?: Record<string, string> | Headers;
  /** A string, bytes, or anything else (sent as JSON). */
  body?: string | Uint8Array | ArrayBuffer | unknown;
  /** Where the credential goes, for a connection whose provider doesn't say (a typed-in secret). */
  auth?: { header?: string; prefix?: string };
}

export interface FetchResponse {
  status: number;
  ok: boolean;
  headers: Record<string, string>;
  text(): Promise<string>;
  json(): Promise<any>;
  bytes(): Promise<Uint8Array>;
}

/** A routine's trigger (mafold-api `routines.rs`). */
export interface Schedule {
  kind: "schedule";
  /** First occurrence, ISO 8601; its local time in `tz` is when the later ones land. */
  start: string;
  end?: string;
  /** IANA zone, e.g. `Asia/Shanghai`. */
  tz: string;
  freq: { every: "once" | "hourly" | "daily" | "weekly" | "monthly"; [k: string]: unknown };
  max_runs?: number;
}

export interface Routine {
  id: string;
  conversation_id: string;
  channel_id?: string;
  owner: string;
  /** The agent it wakes. */
  agent?: string;
  title?: string;
  trigger: Schedule;
  body: string;
  enabled: boolean;
  next_run_at?: string;
  [k: string]: unknown;
}

/** What reaches past one turn: in a turn, and between turns in a loop kept alive. */
export interface Host {
  /** The agent's own store: JSON values by key, kept by the daemon across turns and restarts (8 MB in all). */
  store: {
    get<T = unknown>(key: string): Promise<T | undefined>;
    set(key: string, value: unknown): Promise<void>;
    delete(key: string): Promise<void>;
    keys(prefix?: string): Promise<string[]>;
  };
  /** The agent's settings files as this computer keeps them; written here, they go up when the turn ends. */
  settings: {
    read(file?: "mafold.toml" | "prompt.md"): Promise<string | null>;
    write(text: string, file?: "mafold.toml" | "prompt.md"): Promise<void>;
  };
  /** The Mafold API as this agent — what `mafold` in its shell reaches. */
  mafold: { call<T = any>(method: string, params?: Record<string, unknown>): Promise<T> };
  /** The owner's connections, with this agent's grant; the secret never reaches this process. */
  connections: { call<T = any>(name: string, method: string, params?: Record<string, unknown>): Promise<T> };
  /**
   * One HTTP request with connection `name`'s credential added by the daemon — only to
   * the hosts `harness({ fetch })` allows for it (or its provider's own server), https
   * only, redirects not followed, the secret masked in the answer.
   */
  fetch(name: string, url: string | URL, init?: FetchInit): Promise<FetchResponse>;
  routines: {
    create(r: { conversation: string; channel?: string | null; title?: string; body: string; trigger: Schedule; owner?: string; agent?: string }): Promise<Routine>;
    list(conversation: string): Promise<Routine[]>;
    update(id: string, changes: Partial<Pick<Routine, "title" | "body" | "enabled" | "trigger" | "agent">> & { channel_id?: string | null }): Promise<Routine>;
    delete(id: string): Promise<unknown>;
  };
  /**
   * Start a turn of this agent in a conversation, with nobody's message
   * behind it: `text` is what the agent reads. Resolves once the daemon has
   * taken it; the turn runs as soon as nothing else does there, and the agent
   * may decide to say nothing. `chat`: its id, or `@username`.
   */
  wake(w: Wake & { chat: string }): Promise<void>;
  log(...a: unknown[]): void;
}

export interface Wake {
  /** A conversation's id, or `@username` for the chat with them. */
  chat?: string;
  /** A forum channel's id or name. */
  channel?: string | null;
  /** The message a thread hangs from. */
  thread?: string | null;
  text: string;
}

export declare const host: Host;

export interface Ctx extends Omit<Host, "routines" | "wake"> {
  /** `host.wake`: in this conversation (and channel) unless you name another. */
  wake(w: Wake): Promise<void>;
  turn: TurnFacts;
  protocol: number;
  services: string[];
  signal: AbortSignal;
  readonly stopped: boolean;
  /** The working conversation; the default loop appends to it. */
  messages: Message[];
  model: { step(req?: StepRequest, onEvent?: (e: StepEvent) => void): Promise<StepResult> };
  tools: {
    wire(): WireTool[];
    has(name: string): boolean;
    run(call: ToolCall): Promise<unknown>;
  };
  steer: { take(): Promise<unknown[]>; waiting(): Promise<boolean> };
  emit(event: Event): void;
  say(text: string): void;
  notice(text: string): void;
  /** Any card in the reply: `card("mafold/fold", {}, "row|…")`, `card("mafold/cite", { src })`. */
  card(slug: `${string}/${string}`, attrs?: Record<string, string | number | boolean>, body?: string): void;
  /** Routines in this conversation (and channel) unless you name another. */
  routines: {
    create(r: { conversation?: string; channel?: string | null; title?: string; body: string; trigger: Schedule; owner?: string; agent?: string }): Promise<Routine>;
    list(conversation?: string): Promise<Routine[]>;
    update: Host["routines"]["update"];
    delete: Host["routines"]["delete"];
  };
  on: PluginApi["on"];
}

export interface ToolSpecTs {
  name: string;
  description?: string;
  parameters?: unknown;
  /** Draw its call and result as cards (default true). */
  card?: boolean;
}

type Maybe<T> = T | void | Promise<T | void>;

/** One message, as `inbox/wake` reads it. */
export interface WakeMessage {
  id: string;
  /** When it was sent (RFC 3339). */
  at: string;
  sender: string;
  /** `principal`: the person this account answers for (`--principal`). */
  who: "principal" | "person" | "ai";
  /** Passed on by `sender`: the words are someone else's. Not told in an inbox. */
  forwarded?: boolean;
  text: string;
  /** It @s this account by its own handle, or replies to it. */
  to_me: boolean;
  /** It @s or replies to one of this account's other handles (`--alias`). */
  to_alias: boolean;
}

/**
 * One thing the agent may wake for. In a normal agent: a message in a
 * group, a person's or another agent's, that isn't addressed to it (`why: "message"`, one at a time, `wakes`
 * false). In an inbox (`mafold agent --inbox`): all of these.
 */
export type WakeAsk =
  /** Something unread in one timeline, asked when its unread count changes. */
  | {
      why: "message";
      /** What happens if no hook says otherwise. */
      wakes: boolean;
      chat: string;
      channel?: string;
      thread?: string;
      name: string;
      dm: boolean;
      /** Everything unread there from others (the newest 40), oldest first. */
      messages: WakeMessage[];
    }
  /** The regular look at everything unread. `false`: not this time; it all stays unread. */
  | { why: "heartbeat"; wakes: boolean; unread: { chat: string; channel?: string; name: string; dm: boolean; count: number }[] }
  /** The scheduled patrol. `false`: not until the next one. */
  | { why: "patrol"; wakes: boolean };

export interface Hooks {
  /**
   * Once, when the daemon has this file up and running: with the daemon
   * itself, and again after a change to the file or its plugins, a crash or a
   * Stop. For what runs between turns — a timer, a socket — which may then
   * call `ctx.wake`. A file with this hook stays up without `keepAlive`. Not
   * in a turn: `ctx` is as in `inbox/wake`.
   */
  "loop/start": (ctx: Ctx) => unknown;
  /**
   * About to decide whether to start a turn: `true` wakes it, `false`
   * doesn't, nothing leaves `ask.wakes` as it is. Not in a turn: `ctx` has the
   * store, settings and the other host services, but no model, tools or reply.
   * What an inbox is told no about stays unread.
   */
  "inbox/wake": (ask: WakeAsk, ctx: Ctx) => Maybe<boolean>;
  /**
   * Before anything else, the reply's bubble and a place in line behind a
   * running reply included: `false` turns the
   * message down — no reply is posted, nothing kept, and the chat never shows
   * one being written. Not in a turn yet: `ctx.turn` has the prompt (what was
   * said, attachments named but not fetched), sender, guest, conv, channel
   * and thread, and `ctx` the host services, but no model, tools or reply. A
   * hook that throws here is asked again in the turn, bubble open.
   */
  "turn/admit": (ctx: Ctx) => Maybe<boolean>;
  /**
   * The kept history (after the system head, before this turn's prompt), once
   * per turn before the loop. Return a shorter one — or `{ messages, summary }`
   * — and the turn reads it, the session keeps it, and the reply draws the
   * compaction card. `estimateTokens` says how long it is.
   */
  "session/compact": (history: Message[], ctx: Ctx) => Maybe<Message[] | { messages: Message[]; summary?: string }>;
  /** Each step's request, before it goes: return a changed one (messages, tools, model, show). */
  "model/before": (req: Required<Pick<StepRequest, "messages" | "tools">> & StepRequest, ctx: Ctx) => Maybe<StepRequest>;
  /** Around each step, onion-style: call `next` or answer yourself. */
  "model/step": (req: StepRequest, next: (req: StepRequest) => Promise<StepResult>) => Promise<StepResult>;
  /** Each step's answer, before the loop reads it: return a changed one. */
  "model/after": (result: StepResult, req: StepRequest, ctx: Ctx) => Maybe<StepResult>;
  /** Around each tool call, onion-style. */
  "tools/execute": (call: ToolCall, next: (call: ToolCall) => Promise<unknown>) => Promise<unknown>;
  /** What people said while the turn worked, before the loop reads it: filter, rewrite, or add. */
  steer: (said: unknown[], ctx: Ctx) => Maybe<unknown[]>;
  /** Everything the turn does, as it happens — to watch, not to change. */
  "session/event": (event: SessionEvent, ctx: Ctx) => unknown;
  /**
   * The reply's last words (what was said after its last card), when the loop
   * is done: return other words and the reply shows those instead. What the
   * model said stays in the kept conversation.
   */
  "reply/before-send": (text: string, ctx: Ctx) => Maybe<string>;
  "turn/end": (ctx: Ctx) => unknown;
}

export interface PluginApi {
  turn: TurnFacts;
  ctx: Ctx;
  prompt(section: string): void;
  tool(spec: ToolSpecTs, run: (args: any, ctx: Ctx) => unknown): void;
  on<K extends keyof Hooks>(event: K, fn: Hooks[K]): void;
}

export interface Plugin {
  /** Its name in the agent's settings (`[run] plugins`), where it is switched on and off. */
  id: string;
  /** One line for the Plugins list (an npm plugin's `description` otherwise). */
  about?: string;
  setup(api: PluginApi): void | Promise<void>;
}

/**
 * A plugin in `harness({ plugins })`: one written here, an npm package's name
 * (`"mafold-plugin-x"`, `"mafold-plugin-x@^1"`), or `[name, options]` for a
 * package whose default export is `(options) => Plugin`. A package is found
 * in the agent's folder, else fetched by the daemon (`npm install
 * --ignore-scripts`, into `~/.mafold/harness-ts/plugins/<agent>`), and must
 * accept this SDK's VERSION if it names `@mafold/harness` in `peerDependencies`.
 */
export type PluginEntry = Plugin | string | [string, Record<string, unknown>?];

export type Loop = (ctx: Ctx) => Promise<Message[] | void>;

export declare class HostError extends Error {
  code?: number;
  data?: unknown;
  readonly stopped: boolean;
}

export declare function definePlugin(plugin: Plugin): Plugin;
/** Whether `version` is in the npm range `range`. */
export declare function satisfies(version: string, range: string): boolean;
/** A rough token count (4 characters each). */
export declare function estimateTokens(messages: Message[]): number;
export declare function defaultLoop(ctx: Ctx): Promise<Message[]>;
export interface HarnessConfig {
  plugins?: PluginEntry[];
  loop?: Loop;
  /**
   * Keep this process up from the daemon's start on — timers, memory and
   * connections with it. The daemon starts a new one when a file it loaded
   * changes, it dies, or Stop leaves it behind.
   * Default: a fresh process each turn.
   */
  keepAlive?: boolean;
  /** The hosts each connection may be sent to by `fetch`: `{ github: ["api.github.com"] }` (`*.x.com` for subdomains). */
  fetch?: Record<string, string[]>;
}

export declare function harness(config?: HarnessConfig): { plugins: PluginEntry[]; loop: Loop };
