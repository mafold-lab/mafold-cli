// The SDK against a scripted host: the example harness runs a turn — a step
// that calls its own tool, the tool's cards, a step that answers — and hands
// back the conversation.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const here = (p) => fileURLToPath(new URL(p, import.meta.url));

function host(entry, script) {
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
        services: ["model.step", "tools.run", "steer.take", "steer.waiting", "emit", "log"],
        turn: { prompt: "what time is it", messages: [{ role: "system", content: "You are Ada." }, { role: "user", content: "what time is it" }], tools: [], model: "m", bot: "ada" },
      },
    });
  });
}

test("a turn calls its own tool, draws its cards and answers", async () => {
  let steps = 0;
  const { answer, seen } = await host(here("../examples/mafold.harness.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: [] } };
    if (m.method === "steer.waiting") return { result: { waiting: false } };
    if (m.method === "model.step") {
      steps++;
      if (steps === 1) {
        assert.match(m.params.messages[0].content, /You are Ada\.\n\nYou can tell the time/);
        assert.deepEqual(m.params.tools.map((t) => t.function.name), ["now"]);
        const call = { id: "c1", name: "now", arguments: "{}" };
        return { result: { message: { role: "assistant", content: "", tool_calls: [{ id: "c1", type: "function", function: { name: "now", arguments: "{}" } }] }, content: "", calls: [call] } };
      }
      return { result: { message: { role: "assistant", content: "It's noon." }, content: "It's noon.", calls: [] } };
    }
    return undefined;
  });
  assert.equal(answer.error, undefined);
  assert.deepEqual(answer.messages.map((m) => m.role), ["system", "user", "assistant", "tool", "assistant"]);
  assert.match(answer.messages[3].content, /^\d{4}-\d\d-\d\dT/);
  const emitted = seen.filter((m) => m.method === "emit").map((m) => m.params.type);
  assert.deepEqual(emitted, ["tool_call", "tool_result", "tool_status"]);
  assert.ok(seen.some((m) => m.method === "log" && /now took \d+ ms/.test(m.params.text)));
});

test("Stop mid-step hands back what it has, no error", async () => {
  const { answer } = await host(here("../examples/mafold.harness.ts"), (m) => {
    if (m.method === "steer.take") return { result: { messages: [] } };
    if (m.method === "model.step") return { error: { code: -32001, message: "stopped" } };
    return undefined;
  });
  assert.equal(answer.error, undefined);
  assert.equal(answer.messages.length, 2);
});

test("a loop that throws says why", async () => {
  const { answer } = await host(here("./fixtures/throws.ts"), () => undefined);
  assert.equal(answer.error, "no fuel here");
});

// A host that runs `turns` turns in one process, one after another, as a
// daemon does for a loop kept alive.
function hostTurns(entry, turns, script) {
  const child = spawn(process.execPath, ["--import", here("../src/hooks.mjs"), entry], { stdio: ["pipe", "pipe", "pipe"] });
  const seen = [];
  const answers = [];
  const send = (m) => child.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
  const start = (i) =>
    send({
      id: 0,
      method: "turn.start",
      params: {
        protocol: 1,
        services: ["model.step", "tools.run", "steer.take", "steer.waiting", "emit", "log", "store.get", "store.set", "store.keys", "mafold.call", "connections.fetch"],
        turn: { prompt: "hi", messages: [{ role: "user", content: "hi" }], tools: [], model: "m", bot: "ada:bot", agent: "ada:bot", conv: "c1", channel: null, ...turns[i] },
      },
    });
  return new Promise((resolve, reject) => {
    let stderr = "";
    child.stderr.on("data", (d) => (stderr += d));
    child.on("exit", (code) => code && reject(new Error(`exit ${code}: ${stderr}`)));
    createInterface({ input: child.stdout }).on("line", (line) => {
      const m = JSON.parse(line);
      seen.push(m);
      if (m.id === 0 && !m.method) {
        answers.push(m.result);
        if (answers.length === turns.length) {
          child.kill();
          return resolve({ answers, seen, stderr });
        }
        return start(answers.length);
      }
      const reply = script(m);
      if (m.id !== undefined && reply !== undefined) send({ id: m.id, ...reply });
    });
    start(0);
  });
}

test("outside the turn: hello, admit, store, fetch, routines, a card, and state kept between turns", async () => {
  const store = new Map();
  const fixture = here("./fixtures/outside.ts");
  const { answers, seen } = await hostTurns(fixture, [{ sender: "ada" }, { sender: "mallory" }, { sender: "bob" }], (m) => {
    if (m.method === "store.set") {
      store.set(m.params.key, m.params.value);
      return { result: null };
    }
    if (m.method === "connections.fetch") {
      assert.equal(m.params.name, "github");
      assert.equal(m.params.request.url, "https://api.github.com/user");
      assert.deepEqual(m.params.request.hosts, ["api.github.com"]);
      assert.equal(m.params.request.headers.accept, "application/json");
      return { result: { status: 200, headers: {}, body: '{"login":"ada"}' } };
    }
    if (m.method === "mafold.call") {
      assert.equal(m.params.method, "createRoutine");
      assert.equal(m.params.params.conversation_id, "c1");
      return { result: { id: "r1" } };
    }
    return undefined;
  });

  const hello = seen.find((m) => m.method === "hello");
  assert.equal(hello.params.keep, true);
  assert.ok(hello.params.sources.some((s) => s.endsWith("outside.ts")), hello.params.sources);

  assert.equal(answers[0].messages.at(-1).content, "turn 1");
  // Mallory is turned down: nothing ran for her turn.
  assert.equal(answers[1].declined, true);
  // The same process: the counter went on.
  assert.equal(answers[2].messages.at(-1).content, "turn 2");
  assert.equal(store.get("seen"), 2);

  const texts = seen.filter((m) => m.method === "emit" && m.params.type === "text").map((m) => m.params.text);
  assert.ok(texts.some((t) => t.includes('{% mafold/fold %}\nrow|Turn|1\nhello ada\n{% /mafold/fold %}')), texts);
  assert.equal(seen.filter((m) => m.method === "mafold.call").length, 2);
});
