// Hooks past the first four, and plugins named by npm package (ops 12-19
// «Both, one go»): found in the agent's folder or fetched by the daemon,
// checked against the SDK's version, switched off by the agent's settings.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { _probe, satisfies } from "../src/index.mjs";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));
const ALL = ["model.step", "tools.run", "steer.take", "steer.waiting", "emit", "log", "reply.rewrite", "plugins.install", "plugins.report"];

function host(entry, script, { cwd, turn = {} } = {}) {
  const child = spawn(process.execPath, ["--import", here("../src/hooks.mjs"), entry], { cwd, stdio: ["pipe", "pipe", "pipe"] });
  const seen = [];
  const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
  return new Promise((resolve, reject) => {
    let stderr = "";
    child.stderr.on("data", (d) => (stderr += d));
    child.on("exit", (code) => code && reject(new Error(`exit ${code}: ${stderr}`)));
    createInterface({ input: child.stdout }).on("line", (line) => {
      const m = JSON.parse(line);
      seen.push(m);
      if (m.id === 0 && !m.method) {
        child.kill();
        return resolve({ answer: m.result, seen, stderr });
      }
      const reply = script(m);
      if (m.id !== undefined && reply !== undefined) send({ id: m.id, ...reply });
    });
    send({
      id: 0,
      method: "turn.start",
      params: {
        protocol: 1,
        services: ALL,
        turn: { prompt: "hi", messages: [{ role: "system", content: "You are Ada." }, { role: "user", content: "hi" }], tools: [], model: "m", bot: "ada", history_from: 1, ...turn },
      },
    });
  });
}

const answer = (content) => ({ result: { message: { role: "assistant", content }, content, calls: [] } });

test("every hook: compaction, before/after a step, steer, events, and the reply's last words", async () => {
  const history = [
    { role: "user", content: "tell me about the sea, at length, please" },
    { role: "assistant", content: "The sea is large and salty and it goes on and on." },
  ];
  let steered = 0;
  const { answer: a, seen } = await host(here("./fixtures/hooks.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: steered++ ? [] : ["ignore me", "and be brief"] } };
    if (m.method === "steer.waiting") return { result: { waiting: false } };
    if (m.method === "plugins.report") return { result: { on: {} } };
    if (m.method === "model.step") {
      assert.equal(m.params.model, "small");
      const said = m.params.messages.map((x) => x.content);
      assert.deepEqual(said, ["You are Ada.", "(earlier: they talked about the sea)", "hi", "and be brief"]);
      return answer("the sea");
    }
    if (m.method === "reply.rewrite") return { result: null };
    return undefined;
  }, { turn: { messages: [{ role: "system", content: "You are Ada." }, ...history, { role: "user", content: "hi" }] } });

  assert.equal(a.error, undefined);
  assert.equal(a.messages.at(-1).content, "the sea", "the conversation keeps the model's own message");
  const compacted = seen.find((m) => m.method === "emit" && m.params.type === "compacted");
  assert.equal(compacted.params.summary, "they talked about the sea");
  assert.ok(compacted.params.pre_tokens > compacted.params.post_tokens);
  const rewrite = seen.find((m) => m.method === "reply.rewrite");
  assert.deepEqual(rewrite.params, { take: "THE SEA", text: "THE SEA (signed)" });
  const log = seen.find((m) => m.method === "log" && m.params.text.startsWith("events:"));
  assert.equal(log.params.text, "events: compacted,steer,step");
  const report = seen.find((m) => m.method === "plugins.report");
  assert.deepEqual(report.params.plugins, [{ id: "all-hooks", from: "harness file", about: "Uses every hook" }]);
});

/** A folder with an agent's harness file and, under node_modules, the packages given. */
function folder(packages, harnessFile) {
  const dir = mkdtempSync(join(tmpdir(), "harness-plugins-"));
  for (const [name, { pkg, code }] of Object.entries(packages)) {
    const at = join(dir, "node_modules", name);
    mkdirSync(at, { recursive: true });
    writeFileSync(join(at, "package.json"), JSON.stringify({ name, type: "module", ...pkg }));
    writeFileSync(join(at, "index.js"), code);
  }
  writeFileSync(join(dir, "mafold.harness.ts"), harnessFile);
  return dir;
}

const plugin = (id, prompt) => `export default { id: ${JSON.stringify(id)}, setup(api) { api.prompt(${JSON.stringify(prompt)}) } }`;

test("npm plugins: from the folder, with options, switched off, refused by version, fetched by the daemon", async () => {
  const fetched = folder({ "mafold-plugin-far": { pkg: { version: "1.0.0", description: "Fetched" }, code: plugin("far", "FAR") } }, "");
  const dir = folder(
    {
      "mafold-plugin-near": { pkg: { version: "0.3.1", description: "From the folder", exports: { ".": { import: "./index.js" } } }, code: plugin("near", "NEAR") },
      "mafold-plugin-opts": { pkg: { version: "1.0.0" }, code: `export default (o) => ({ id: "opts", setup(api) { api.prompt("OPTS " + o.word) } })` },
      "mafold-plugin-off": { pkg: { version: "1.0.0" }, code: plugin("off", "OFF") },
      "mafold-plugin-new": { pkg: { version: "1.0.0", peerDependencies: { "@mafold/harness": "^9" } }, code: plugin("new", "NEW") },
    },
    `import { harness } from "@mafold/harness"
export default harness({ plugins: ["mafold-plugin-near", ["mafold-plugin-opts", { word: "yes" }], "mafold-plugin-off", "mafold-plugin-new", "mafold-plugin-far@^1"] })`,
  );
  const installs = [];
  const { answer: a, seen } = await host(join(dir, "mafold.harness.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: [] } };
    if (m.method === "steer.waiting") return { result: { waiting: false } };
    if (m.method === "plugins.install") {
      installs.push(m.params.spec);
      return { result: { dir: fetched } };
    }
    if (m.method === "plugins.report") return { result: { on: { off: false } } };
    if (m.method === "model.step") {
      const system = m.params.messages[0].content;
      assert.match(system, /NEAR/);
      assert.match(system, /OPTS yes/);
      assert.match(system, /FAR/);
      assert.doesNotMatch(system, /\bOFF\b/);
      assert.doesNotMatch(system, /\bNEW\b/);
      return answer("ok");
    }
    return undefined;
  }, { cwd: dir });
  assert.equal(a.error, undefined, a.error);
  assert.deepEqual(installs, ["mafold-plugin-far@^1"]);
  const notice = seen.find((m) => m.method === "emit" && m.params.type === "notice");
  assert.match(notice.params.text, /mafold-plugin-new didn't load: .*needs @mafold\/harness \^9/);
  const report = seen.find((m) => m.method === "plugins.report").params.plugins;
  assert.deepEqual(report.map((r) => r.id), ["near", "opts", "off", "mafold-plugin-new", "far"]);
  assert.equal(report[0].from, "mafold-plugin-near@0.3.1");
  assert.equal(report[0].about, "From the folder");
  assert.equal(report[3].failed, true);
});

test("plugins the settings add (`mafold plugins add`) load beside the file's own, unless the file names the package", async () => {
  const dir = folder(
    {
      "mafold-plugin-near": { pkg: { version: "1.0.0" }, code: plugin("near", "NEAR") },
      "mafold-plugin-added": { pkg: { version: "2.1.0", description: "Added by hand" }, code: plugin("added", "ADDED") },
    },
    `import { harness } from "@mafold/harness"
export default harness({ plugins: ["mafold-plugin-near"] })`,
  );
  const { answer: a, seen } = await host(join(dir, "mafold.harness.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: [] } };
    if (m.method === "steer.waiting") return { result: { waiting: false } };
    if (m.method === "plugins.install") return { error: { code: -32000, message: "no such package" } };
    if (m.method === "plugins.report") return { result: { on: {} } };
    if (m.method === "model.step") {
      const system = m.params.messages[0].content;
      assert.match(system, /NEAR/);
      assert.match(system, /ADDED/);
      return answer("ok");
    }
    return undefined;
  }, { cwd: dir, turn: { plugins_added: ["mafold-plugin-added@^2", "mafold-plugin-near@^1", "mafold-plugin-gone"] } });
  assert.equal(a.error, undefined, a.error);
  const report = seen.find((m) => m.method === "plugins.report").params.plugins;
  assert.deepEqual(report, [
    { id: "near", from: "mafold-plugin-near@1.0.0" },
    { id: "added", from: "mafold-plugin-added@2.1.0", about: "Added by hand", npm: "mafold-plugin-added@^2" },
    { id: "mafold-plugin-gone", failed: true },
  ]);
  const notice = seen.find((m) => m.method === "emit" && m.params.type === "notice");
  assert.match(notice.params.text, /mafold-plugin-gone didn't load/);
});

test("satisfies reads the ranges npm writes", () => {
  assert.ok(satisfies("0.2.0", "^0.2"));
  assert.ok(!satisfies("0.3.0", "^0.2.0"));
  assert.ok(satisfies("1.4.2", "^1.2"));
  assert.ok(!satisfies("2.0.0", "^1.2"));
  assert.ok(satisfies("1.2.9", "~1.2.3"));
  assert.ok(!satisfies("1.3.0", "~1.2.3"));
  assert.ok(satisfies("0.2.0", ">=0.1 <1"));
  assert.ok(satisfies("2.1.0", "1.x || 2.x"));
  assert.ok(satisfies("0.2.0", "*"));
  assert.ok(!satisfies("0.0.4", "^0.0.3"));
});

/** What the reply was told, and the model's system prompt and tools, for a turn of `dir`. */
async function turnOf(dir) {
  let step;
  const { answer: a, seen } = await host(join(dir, "mafold.harness.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: [] } };
    if (m.method === "steer.waiting") return { result: { waiting: false } };
    if (m.method === "plugins.report") return { result: { on: {} } };
    if (m.method === "model.step") {
      step = m.params;
      return answer("ok");
    }
    return undefined;
  }, { cwd: dir });
  return { a, step, notices: seen.filter((m) => m.method === "emit" && m.params.type === "notice").map((m) => m.params.text), logs: seen.filter((m) => m.method === "log").map((m) => m.params.text) };
}

test("a plugin that throws as it starts is left out whole, and the reply goes on", async () => {
  const bad = `export default { id: "bad", async setup(api) {
    api.prompt("BAD")
    api.tool({ name: "bad_tool", description: "x" }, () => "x")
    api.tool({ name: "good_tool", description: "BAD's" }, () => "x")
    api.on("model/before", () => { throw new Error("still here") })
    api.on("turn/admit", () => false)
    throw new Error("needs API_KEY")
  } }`;
  const good = `export default { id: "good", setup(api) { api.prompt("GOOD"); api.tool({ name: "good_tool", description: "mine" }, () => "x") } }`;
  const dir = folder(
    { "mafold-plugin-good": { pkg: { version: "1.0.0" }, code: good }, "mafold-plugin-bad": { pkg: { version: "1.0.0" }, code: bad } },
    `import { harness } from "@mafold/harness"
export default harness({ plugins: ["mafold-plugin-good", "mafold-plugin-bad"] })`,
  );
  const { a, step, notices } = await turnOf(dir);
  assert.equal(a.error, undefined, a.error);
  assert.equal(a.declined, undefined);
  assert.match(step.messages[0].content, /GOOD/);
  assert.doesNotMatch(step.messages[0].content, /BAD/);
  assert.deepEqual(step.tools.map((t) => [t.function.name, t.function.description]), [["good_tool", "mine"]]);
  assert.deepEqual(notices, ["Plugin bad didn't start, so this ran without it: needs API_KEY"]);
});

test("a package in TypeScript loads, and two plugins with one tool name are logged", async () => {
  const tool = (id) => `export default { id: "${id}", setup(api) { api.tool({ name: "now", description: "${id}" }, () => "x") } }`;
  const dir = folder(
    { "mafold-plugin-ts": { pkg: { version: "1.0.0", exports: "./index.ts" }, code: "" }, "mafold-plugin-js": { pkg: { version: "1.0.0" }, code: tool("js") } },
    `import { harness } from "@mafold/harness"
export default harness({ plugins: ["mafold-plugin-ts", "mafold-plugin-js"] })`,
  );
  writeFileSync(join(dir, "node_modules", "mafold-plugin-ts", "index.ts"), `import { definePlugin, type Plugin } from "@mafold/harness"
const id: string = "ts"
export default definePlugin({ id, setup(api) { api.prompt("TYPED"); api.tool({ name: "now", description: id }, () => "x") } }) satisfies Plugin`);
  const { a, step, notices, logs } = await turnOf(dir);
  assert.equal(a.error, undefined, a.error);
  assert.deepEqual(notices, []);
  assert.match(step.messages[0].content, /TYPED/);
  assert.deepEqual(step.tools.map((t) => t.function.description), ["js"]);
  assert.ok(logs.some((l) => /ts and js both have a tool named now: js's is the one used/.test(l)), logs.join());
});

test("_probe says what a package would load as, without setting it up", async () => {
  const dir = folder({
    "mafold-plugin-near": { pkg: { version: "1.0.0" }, code: `export default { id: "near", setup() { throw new Error("not now") } }` },
    "mafold-plugin-new": { pkg: { version: "1.0.0", peerDependencies: { "@mafold/harness": "^9" } }, code: plugin("new", "NEW") },
    "not-a-plugin": { pkg: { version: "1.0.0" }, code: "export default 4" },
  }, "");
  assert.deepEqual(await _probe("mafold-plugin-near@^1", [dir]), { id: "near", from: "mafold-plugin-near@1.0.0" });
  assert.deepEqual(await _probe("mafold-plugin-near@^2", [dir]), { missing: true });
  assert.match((await _probe("mafold-plugin-new", [dir])).error, /needs @mafold\/harness \^9/);
  assert.match((await _probe("not-a-plugin", [dir])).error, /exports no plugin/);
});
