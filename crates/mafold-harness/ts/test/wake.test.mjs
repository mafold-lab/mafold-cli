// `inbox/wake`: a plugin decides, before any turn, whether an inbox wakes
// (ops 12-22 «我希望讓plugin也能決定是否wakeup»).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));

/** Ask the loop at `entry` about `asks`; `store` answers its store. */
function wake(entry, asks, store = {}) {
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
      if (m.id === 0 && !m.method) {
        child.kill();
        return resolve({ result: m.result, error: m.error, seen });
      }
      if (m.method === "store.get") return send({ id: m.id, result: { value: store[m.params.key] ?? null } });
      if (m.method === "store.set") return (store[m.params.key] = m.params.value), send({ id: m.id, result: null });
      if (m.id !== undefined) send({ id: m.id, error: { code: -32601, message: `${m.method} needs a turn` } });
    });
    send({
      id: 0,
      method: "wake.ask",
      params: { protocol: 1, services: ["store.get", "store.set"], turn: { prompt: "", messages: [], tools: [], agent: "ada", workdir: "/w" }, asks },
    });
  });
}

const msg = (who, text = "hi") => ({ id: "m", at: "2026-12-22T10:00:00Z", sender: "x", who, text, to_me: false, to_alias: false });
const dm = (wakes, ...messages) => ({ why: "message", wakes, chat: "c", name: "x", dm: true, messages });

test("a hook says yes, no, or nothing — each ask in order, a budget kept in the store", async () => {
  const store = { beats: 1 };
  const beat = { why: "heartbeat", wakes: true, unread: [] };
  const { result } = await wake(
    here("./fixtures/wake.ts"),
    [dm(false, msg("principal")), dm(true, msg("person", "spam")), dm(true, msg("person")), dm(false, msg("ai")), beat, beat, { why: "patrol", wakes: true }],
    store,
  );
  assert.deepEqual(result, { hooks: 3, wakes: [true, false, true, false, true, false, true] });
  assert.equal(store.beats, 2);
});

test("a hook that throws, or reaches for a turn's own parts, leaves the answer as it was", async () => {
  const { result, seen } = await wake(here("./fixtures/wake.ts"), [dm(true, msg("person", "boom")), dm(false, msg("person", "think"))]);
  assert.deepEqual(result.wakes, [true, false]);
  const logs = seen.filter((m) => m.method === "log").map((m) => m.params.text);
  assert.ok(logs.some((l) => l === "inbox/wake: boom") && logs.some((l) => l.includes("needs a turn")), logs.join("\n"));
});

test("a file with no such hook says so", async () => {
  const { result } = await wake(here("./fixtures/hooks.ts"), [dm(true, msg("person"))]);
  assert.deepEqual(result, { hooks: 0, wakes: [] });
});
