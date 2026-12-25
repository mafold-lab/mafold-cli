// `loop/start` and `wake`: a plugin that runs between turns and starts one
// itself (ops 12-23 «先补口子 主要考虑接在Mafold»).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));

/** Open the loop at `entry` with `method`; `serve` answers what it asks; done once `until` says so. */
function run(entry, method, turn, serve, until) {
  const child = spawn(process.execPath, ["--import", here("../src/hooks.mjs"), entry], { stdio: ["pipe", "pipe", "pipe"] });
  const seen = [];
  const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
  return new Promise((resolve, reject) => {
    let stderr = "";
    child.stderr.on("data", (d) => (stderr += d));
    child.on("exit", (code) => code && reject(new Error(`exit ${code}: ${stderr}`)));
    createInterface({ input: child.stdout }).on("line", (line) => {
      const m = JSON.parse(line);
      seen.push(m);
      if (m.method && m.id !== undefined) send({ id: m.id, ...serve(m) });
      if (until(seen)) {
        child.kill();
        resolve(seen);
      }
    });
    send({ id: 0, method, params: { protocol: 1, services: ["wake"], turn: { prompt: "", messages: [], tools: [], agent: "ada", workdir: "/w", ...turn } } });
  });
}

const logs = (seen) => seen.filter((m) => m.method === "log").map((m) => m.params.text);

test("loop/start runs once, a broken hook aside, and its timer wakes the agent between turns", async () => {
  const seen = await run(
    here("./fixtures/start.ts"),
    "loop.start",
    {},
    (m) => (m.params.chat === "refused" ? { error: { code: -32000, message: "not in that chat" } } : { result: {} }),
    (s) => logs(s).includes("not in that chat"),
  );
  assert.deepEqual(seen.find((m) => m.id === 0 && !m.method).result, { hooks: 2 });
  assert.deepEqual(seen.filter((m) => m.method === "wake").map((m) => m.params), [
    { chat: "c1", channel: "ch", text: "tick" },
    { chat: "refused", text: "x" },
  ]);
  const said = logs(seen);
  assert.ok(said.includes("loop/start: one that breaks"), said.join("\n"));
  assert.ok(said.some((l) => l.includes("needs a chat")) && said.some((l) => l.includes("needs text")), said.join("\n"));
});

test("a file with no such hook says so", async () => {
  const seen = await run(here("./fixtures/hooks.ts"), "loop.start", {}, () => ({ result: {} }), (s) => s.some((m) => m.id === 0 && !m.method));
  assert.deepEqual(seen.at(-1).result, { hooks: 0 });
});

test("asked between turns, a plugin that didn't start is an error, not a file without the hook", async () => {
  for (const method of ["wake.ask", "turn.ask", "loop.start"]) {
    const seen = await run(here("./fixtures/broken-setup.ts"), method, {}, () => ({ result: {} }), (s) => s.some((m) => m.id === 0 && !m.method));
    assert.match(seen.at(-1).error?.message ?? "", /offline didn't start.*no network yet/, method);
  }
});

test("in a turn, wake is this conversation's unless it names another; an older daemon says to update", async () => {
  const seen = await run(
    here("./fixtures/wake-turn.ts"),
    "turn.start",
    { conv: "here", channel: "ch" },
    (m) => (m.params.text === "old" ? { error: { code: -32601, message: "no such method" } } : { result: {} }),
    (s) => s.some((m) => m.id === 0 && !m.method),
  );
  assert.deepEqual(seen.filter((m) => m.method === "wake").map((m) => m.params), [
    { chat: "here", channel: "ch", text: "a" },
    { chat: "@bob", text: "b" },
    { chat: "here", channel: "ch", text: "old" },
  ]);
  assert.ok(logs(seen).some((l) => l.includes("update it")));
});
