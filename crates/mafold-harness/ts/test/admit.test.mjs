// `turn/admit` asked before the reply's bubble opens (`turn.ask`; ops 12-23
// «不发那个generating气泡»), and not a second time in the turn it let through.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));

/** Send `method` with `turn` to the fixture; what it answered and logged. */
function call(fixture, method, turn) {
  const child = spawn(process.execPath, ["--import", here("../src/hooks.mjs"), here(fixture)], { stdio: ["pipe", "pipe", "pipe"] });
  const logs = [];
  const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
  return new Promise((resolve, reject) => {
    let stderr = "";
    child.stderr.on("data", (d) => (stderr += d));
    child.on("exit", (code) => code && reject(new Error(`exit ${code}: ${stderr}`)));
    createInterface({ input: child.stdout }).on("line", (line) => {
      const m = JSON.parse(line);
      if (m.method === "log") logs.push(m.params.text);
      if (m.id === 0 && !m.method) {
        child.kill();
        return resolve({ ...m, logs });
      }
      if (m.id !== undefined) send({ id: m.id, error: { code: -32601, message: `${m.method} needs a turn` } });
    });
    send({ id: 0, method, params: { protocol: 1, services: [], turn: { prompt: "", messages: [], tools: [], agent: "ada", workdir: "/w", ...turn } } });
  });
}

test("asked before the turn: yes, no, and a file without the hook", async () => {
  assert.deepEqual((await call("./fixtures/admit.ts", "turn.ask", { sender: "ada", thread: "t1" })).result, { hooks: 1, admit: true });
  assert.deepEqual((await call("./fixtures/admit.ts", "turn.ask", { sender: "mallory" })).result, { hooks: 1, admit: false });
  assert.deepEqual((await call("./fixtures/wake.ts", "turn.ask", { sender: "ada" })).result, { hooks: 0, admit: null });
});

test("a hook that needs the model has no answer yet: the turn asks again", async () => {
  const { result, logs } = await call("./fixtures/admit.ts", "turn.ask", { sender: "think" });
  assert.deepEqual(result, { hooks: 1, admit: null });
  assert.ok(logs.some((l) => l.startsWith("turn/admit: ")), logs.join("\n"));
});

test("a message taken before its bubble isn't asked about in the turn", async () => {
  assert.equal((await call("./fixtures/admit.ts", "turn.start", { sender: "mallory" })).result.declined, true);
  assert.equal((await call("./fixtures/admit.ts", "turn.start", { sender: "mallory", admitted: true })).result.declined, undefined);
});
