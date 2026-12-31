//! The bridge: a loop written in TypeScript (`@mafold/harness`, `ts/`) run on
//! this crate's parts (ops 12-17 «他要能够通过ts来拼一个完整的harness 能借力原本
//! rust基建的»).
//!
//! A host builds the same [`Turn`] it would hand [`kernel::run`] — fuel and
//! model runtime, plugins and their tools, history, Stop and the steer
//! mailbox, the tap the reply is drawn from — and hands it here instead,
//! with the two ends of a pipe to the loop's process. The loop decides WHAT
//! happens; everything it asks for is done here, the way the kernel does it:
//!
//! - `model.step` — one step on the turn's runtime (its fallbacks, retries
//!   and provider quirks included). Text and thinking reach the reply as they
//!   stream, unless the loop asks for `show: false`; the answer comes back as
//!   the assistant message ready to append, so no loop learns a provider's
//!   shape. The key the step spends never crosses the pipe.
//! - `tools.run` — one call on the plugin that offers it, drawn as the same
//!   cards the kernel draws.
//! - `steer.take` / `steer.waiting` — what people said while it worked, with
//!   its seam drawn.
//! - `emit` — the loop's own events (its own tools' cards, a notice, a
//!   compaction it made of its history).
//! - `reply.rewrite` — the reply's last words taken back and said otherwise
//!   (a `reply/before-send` hook, ops 12-19 «Both, one go»): only when they
//!   are still the reply's tail, the way a restarted stream un-says itself.
//! - whatever the host adds ([`Host`]): what lives outside one turn — the
//!   agent's storage, its settings, the server's API, its owner's
//!   connections. The CLI serves them (`mafold-cli` `harness/ts_loop.rs`).
//!
//! Wire: newline-delimited JSON-RPC 2.0, both ways, one message per line,
//! as channels of lines (the host owns the pipes: one process may serve many
//! turns, `mafold-cli` `ts_loop.rs`). The host opens with a `turn.start` request (id 0); the loop's answer to it
//! — `{messages}`, the conversation as it leaves it — ends the turn. Stop is
//! a `turn.stop` notification; a loop that doesn't answer within
//! [`STOP_GRACE`] is left behind as stopped.
//!
//! Requests are served one at a time, in order: a loop that runs two tools
//! at once has them run one after the other, as the kernel runs them.
//!
//! A loop may decline the turn (its `turn/admit` hook said no): the answer
//! carries `declined`, and the host posts nothing for it.

use std::time::{Duration, Instant};

use futures::StreamExt;
use mafold_transcript::{Advance, AgentEvent, RunStats, Transcript};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::kernel::{assistant_value, draw_thought, Turn};
use crate::runtime::{unrunnable_call, ChatEvent, ToolCall};

/// The `@mafold/harness` SDK a host writes out for a TypeScript loop. Read
/// here, relative to this crate, so they travel wherever the crate is
/// vendored — the public cli mirror carries `crates/mafold-harness/` but
/// nothing at the monorepo's root (cli@0.9.205's public build died on a
/// `../../../mafold-harness/ts` path from mafold-cli).
pub const SDK_INDEX: &str = include_str!("../ts/src/index.mjs");
pub const SDK_TYPES: &str = include_str!("../ts/src/index.d.ts");
pub const SDK_HOOKS: &str = include_str!("../ts/src/hooks.mjs");

/// The wire's version, in `turn.start`. A loop that needs more says so.
pub const PROTOCOL: u32 = 1;

/// What this host serves, in `turn.start`, so a newer `@mafold/harness` on an
/// older CLI can tell what it may ask for rather than find out by failing.
pub const SERVICES: &[&str] = &["model.step", "tools.run", "steer.take", "steer.waiting", "emit", "reply.rewrite", "log"];

/// How long a loop told to stop has to answer before it is left behind.
pub const STOP_GRACE: Duration = Duration::from_secs(3);

/// The error code of a request cut short by Stop.
const STOPPED: i64 = -32001;

/// How often a working turn says it is alive while the loop is quiet.
const PULSE_EVERY: Duration = Duration::from_secs(1);

/// How the turn ended, when the loop answered it (or was stopped).
#[derive(Debug, Default)]
pub struct Ended {
    pub stopped: bool,
    /// The loop turned the message down: nothing is to be posted for it.
    pub declined: bool,
    /// Stopped, and the loop never answered within [`STOP_GRACE`]: its
    /// process is in no state to serve another turn.
    pub abandoned: bool,
}

/// What a host serves a loop besides the turn's own parts: the methods that
/// reach past one turn (storage, settings, the server, connections). Asked
/// for any method the bridge doesn't serve itself; `None` = not one of its.
#[async_trait::async_trait]
pub trait Host: Send + Sync {
    /// The methods it serves, added to `turn.start`'s `services`.
    fn services(&self) -> Vec<String>;
    async fn call(&self, method: &str, params: &Value) -> Option<Result<Value, String>>;
}

struct RpcError {
    code: i64,
    message: String,
    data: Option<Value>,
}

impl RpcError {
    fn new(message: impl Into<String>) -> Self {
        Self { code: -32000, message: message.into(), data: None }
    }
    fn stopped() -> Self {
        Self { code: STOPPED, message: "stopped".into(), data: None }
    }
}

/// Run one turn on the loop whose lines come in on `incoming` and go out on `out`.
///
/// `facts` is what the host adds to `turn.start` besides the messages, tools
/// and model (the prompt, the session, the conversation, the folder): passed
/// through as the loop's `turn`. `Err` = the turn failed, in words for the
/// person; whatever the reply already shows stays.
pub async fn serve(
    turn: Turn,
    facts: Value,
    host: Option<&dyn Host>,
    incoming: &mut mpsc::UnboundedReceiver<String>,
    out: &mpsc::UnboundedSender<String>,
) -> Result<Ended, String> {
    let writer = out;
    let Turn { ctx, runtime, plugins, tools, messages, model, live, tap, keep, .. } = turn;
    let mut tx = Transcript::new();
    if let Some(t) = &tap {
        tx.set_tap(t.clone());
    }
    let started = Instant::now();
    let mut stats = RunStats {
        run_id: Some(ctx.draft_id.unwrap_or_else(uuid::Uuid::new_v4).to_string()),
        model: ctx.model.clone(),
        started_at_ms: Some(mafold_transcript::stats::now_ms()),
        ..Default::default()
    };
    tx.push(&AgentEvent::Stats(stats.clone()));
    let mut states: Vec<Box<dyn std::any::Any + Send>> = plugins.iter().map(|p| p.new_turn()).collect();

    let mut start = match facts {
        Value::Object(o) => Value::Object(o),
        _ => json!({}),
    };
    start["messages"] = Value::Array(messages);
    start["tools"] = Value::Array(tools.specs.iter().map(|s| s.wire()).collect());
    start["model"] = json!(model);
    start["bot"] = json!(ctx.bot);
    let mut services: Vec<String> = SERVICES.iter().map(|s| s.to_string()).collect();
    services.extend(host.map(|h| h.services()).unwrap_or_default());
    let open = json!({
        "jsonrpc": "2.0", "id": 0, "method": "turn.start",
        "params": { "protocol": PROTOCOL, "services": services, "turn": start },
    });
    send(writer, &open)?;

    let mut executed = 0u64;
    // The loop said something to the person: the reply isn't empty, even with
    // no card in it.
    let mut spoke = false;
    let mut stop_by: Option<tokio::time::Instant> = None;
    let mut abandoned = false;
    let mut pulse = tokio::time::interval(PULSE_EVERY);
    pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let answer: Result<Value, String> = loop {
        let grace = async {
            match stop_by {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let line = tokio::select! {
            biased;
            _ = live.cancelled(), if stop_by.is_none() => {
                stop_by = Some(tokio::time::Instant::now() + STOP_GRACE);
                let _ = send(writer, &json!({ "jsonrpc": "2.0", "method": "turn.stop" }));
                continue;
            }
            _ = grace => {
                abandoned = true;
                break Ok(json!({}));
            }
            _ = pulse.tick() => {
                if let Some(t) = &tap { t(&AgentEvent::Pulse { chars: 0, tokens: None }); }
                continue;
            }
            line = incoming.recv() => line,
        };
        let Some(line) = line else {
            break Err("the TypeScript loop's process ended before it finished the turn".into());
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            // A stray `console.log` on stdout: the loop's to see, not the wire's.
            tracing::info!("harness.ts({}): {line}", ctx.bot);
            continue;
        };
        if msg.get("method").is_none() && msg["id"] == json!(0) {
            break match msg.get("error") {
                Some(e) => Err(e["message"].as_str().unwrap_or("the TypeScript loop failed").to_string()),
                None => Ok(msg["result"].clone()),
            };
        }
        let id = msg.get("id").cloned();
        let params = &msg["params"];
        let result: Result<Value, RpcError> = match msg["method"].as_str().unwrap_or_default() {
            "model.step" => {
                let default_model = model.clone();
                step(&*runtime, &*live, &mut tx, &tap, writer, id.clone(), params, default_model).await.map(|(done, s)| {
                    stats.add_request(&s);
                    spoke |= params["show"].as_bool() != Some(false) && done["content"].as_str().is_some_and(|c| !c.trim().is_empty());
                    done
                })
            }
            "tools.run" => {
                let call = ToolCall {
                    id: params["call"]["id"].as_str().unwrap_or_default().to_string(),
                    name: params["call"]["name"].as_str().unwrap_or_default().to_string(),
                    arguments: match &params["call"]["arguments"] {
                        Value::String(s) => s.clone(),
                        Value::Null => "{}".into(),
                        other => other.to_string(),
                    },
                    extra: Default::default(),
                };
                if live.is_cancelled() {
                    Err(RpcError::stopped())
                } else if let Some(why) = unrunnable_call(&call, false) {
                    executed += 1;
                    tx.push(&AgentEvent::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        input: json!({ "detail": "malformed arguments — not run" }),
                    });
                    tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: why.clone() });
                    tx.push(&AgentEvent::ToolStatus { id: call.id.clone(), failed: true });
                    Ok(json!({ "content": why, "ran": false }))
                } else {
                    match tools.route.get(&call.name) {
                        None => Err(RpcError::new(format!("no tool named {} on this turn", call.name))),
                        Some(&idx) => {
                            executed += 1;
                            let run = plugins[idx].execute(&ctx, states[idx].as_mut(), &mut tx, &call);
                            let reply = tokio::select! {
                                biased;
                                _ = live.cancelled() => None,
                                reply = run => Some(reply),
                            };
                            match reply {
                                None => Err(RpcError::stopped()),
                                // A picture comes back as content parts
                                // (`mafold_content`), as the kernel hands it on.
                                Some(reply) => Ok(json!({
                                    "content": serde_json::from_str::<Value>(&reply)
                                        .ok()
                                        .and_then(|v| v.get("mafold_content").cloned())
                                        .filter(Value::is_array)
                                        .unwrap_or(Value::String(reply)),
                                    "ran": true,
                                })),
                            }
                        }
                    }
                }
            }
            "steer.take" => {
                let mut said = Vec::new();
                for (seam, content) in live.boundary().await {
                    if let Some(seam) = seam {
                        tx.push(&AgentEvent::Steered(seam));
                    }
                    said.push(content);
                }
                Ok(json!({ "messages": said }))
            }
            "steer.waiting" => Ok(json!({ "waiting": live.words_waiting().await })),
            "emit" => {
                spoke |= params["type"] == "text" && params["text"].as_str().is_some_and(|t| !t.trim().is_empty());
                // The loop's own tool: one more step in the reply's count.
                executed += u64::from(params["type"] == "tool_call");
                emit(&mut tx, params).map(|_| Value::Null)
            }
            "reply.rewrite" => {
                let take = params["take"].as_str().unwrap_or_default();
                let text = params["text"].as_str().unwrap_or_default();
                if take.is_empty() {
                    Err(RpcError::new("reply.rewrite needs the words to take back (take)"))
                } else if tx.push(&AgentEvent::TextRewind(take.to_string())) == Advance::Quiet {
                    // Not the reply's tail (a card came after, or the words
                    // were never said as given): nothing changes.
                    Err(RpcError::new("those aren't the reply's last words, so they stay"))
                } else {
                    spoke |= !text.trim().is_empty();
                    if !text.is_empty() {
                        tx.push(&AgentEvent::Text(text.to_string()));
                    }
                    Ok(Value::Null)
                }
            }
            // Where the person running the loop looks: the host's own log.
            "log" => {
                eprintln!("[harness.ts @{}] {}", ctx.bot, params["text"].as_str().unwrap_or_default());
                Ok(Value::Null)
            }
            other => match host {
                Some(h) => match h.call(other, params).await {
                    Some(r) => r.map_err(RpcError::new),
                    None => Err(RpcError { code: -32601, message: format!("no method {other} here"), data: None }),
                },
                None => Err(RpcError { code: -32601, message: format!("no method {other} here"), data: None }),
            },
        };
        if let Some(id) = id {
            let reply = match result {
                Ok(v) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
                Err(e) => {
                    let mut err = json!({ "code": e.code, "message": e.message });
                    if let Some(d) = e.data {
                        err["data"] = d;
                    }
                    json!({ "jsonrpc": "2.0", "id": id, "error": err })
                }
            };
            send(writer, &reply)?;
        }
    };

    let stopped = stop_by.is_some() || live.is_cancelled();
    let result = answer?;
    // Turned down: not a turn of the conversation's at all.
    if result["declined"] == json!(true) && executed == 0 && !spoke {
        tx.seal();
        return Ok(Ended { declined: true, ..Default::default() });
    }
    if let (Some(k), Some(all)) = (keep, result.get("messages").and_then(Value::as_array)) {
        k(all.clone());
    }
    if let Some(e) = result.get("error").and_then(Value::as_str) {
        tx.seal();
        return Err(e.to_string());
    }
    if stopped {
        tx.seal();
        return Ok(Ended { stopped: true, abandoned, ..Default::default() });
    }
    if executed == 0 && !spoke && tx.content().trim().is_empty() {
        return Err(mafold_transcript::failure::empty_reply(model.as_deref().unwrap_or("the model")));
    }
    for (p, state) in plugins.iter().zip(states.iter_mut()) {
        if let Some((_, ran)) = p.spent(state.as_mut()) {
            stats.absorb(&ran);
        }
    }
    stats.tool_calls = Some(executed);
    tx.push(&AgentEvent::Stats(stats));
    tx.push(&AgentEvent::Done { duration_ms: Some(started.elapsed().as_secs_f64() * 1000.0), cost_usd: None, tokens: None });
    Ok(Ended::default())
}

/// One model step for the loop: streamed to the reply (unless `show: false`)
/// and to the loop as `model.event`s, answered with the step whole.
#[allow(clippy::too_many_arguments)]
async fn step(
    runtime: &dyn crate::ModelRuntime,
    live: &dyn crate::Live,
    tx: &mut Transcript,
    tap: &Option<mafold_transcript::Tap>,
    writer: &mpsc::UnboundedSender<String>,
    id: Option<Value>,
    params: &Value,
    default_model: Option<String>,
) -> Result<(Value, RunStats), RpcError> {
    let Some(messages) = params["messages"].as_array().cloned() else {
        return Err(RpcError::new("model.step needs messages"));
    };
    let tools = params.get("tools").filter(|t| t.as_array().is_some_and(|a| !a.is_empty())).cloned();
    let model = params["model"].as_str().map(str::to_string).or(default_model);
    let show = params["show"].as_bool().unwrap_or(true);
    let mut chat = runtime.step(messages, tools, true, model);
    let mut thought = String::new();
    // What the reply read before this step said anything, and what it has
    // said since — what a broken stream takes back.
    let mut before: Option<Transcript> = None;
    let mut said = String::new();
    loop {
        let ev = tokio::select! {
            biased;
            _ = live.cancelled() => return Err(RpcError::stopped()),
            ev = chat.next() => match ev {
                Some(ev) => ev,
                None => return Err(RpcError::new(format!("{}: stream ended with no message", runtime.label()))),
            },
        };
        let event = |kind: &str, text: &str| {
            json!({ "jsonrpc": "2.0", "method": "model.event", "params": { "step": id, "type": kind, "text": text } })
        };
        match ev {
            ChatEvent::Thinking(t) => {
                send(writer, &event("thinking", &t)).map_err(RpcError::new)?;
                thought.push_str(&t);
            }
            ChatEvent::Text(t) => {
                send(writer, &event("text", &t)).map_err(RpcError::new)?;
                if show {
                    if before.is_none() {
                        before = Some(tx.clone());
                    }
                    draw_thought(tx, &mut thought);
                    said.push_str(&t);
                    tx.push(&AgentEvent::Text(t));
                }
            }
            ChatEvent::Restart => {
                send(writer, &event("restart", "")).map_err(RpcError::new)?;
                thought.clear();
                if let Some(kept) = before.take() {
                    if let Some(t) = tap {
                        t(&AgentEvent::TextRewind(std::mem::take(&mut said)));
                    }
                    *tx = kept;
                }
            }
            ChatEvent::Pulse => {}
            ChatEvent::Ran(ev) => {
                if show {
                    draw_thought(tx, &mut thought);
                    tx.push(&ev);
                }
            }
            ChatEvent::Failed(e) => return Err(RpcError::new(e)),
            ChatEvent::QuotaExhausted { kind, resets_at, detail } => {
                return Err(RpcError {
                    code: -32002,
                    message: mafold_transcript::failure::quota_refused(&detail, &kind, resets_at),
                    data: Some(json!({ "kind": kind, "resets_at": resets_at })),
                })
            }
            ChatEvent::Done(m) => {
                if show {
                    draw_thought(tx, &mut thought);
                }
                let done = json!({
                    "message": assistant_value(&m),
                    "content": m.content,
                    "calls": m.calls.iter().map(|c| json!({ "id": c.id, "name": c.name, "arguments": c.arguments })).collect::<Vec<_>>(),
                    "thinking": thought,
                    "truncated": m.truncated,
                    "stop_reason": m.stop_reason,
                    "tokens": m.tokens,
                    "input_tokens": m.input_tokens,
                });
                return Ok((done, m.stats));
            }
        }
    }
}

/// The loop's own event onto the reply — the small set a loop has reason to
/// draw itself: its words, a notice, and its own tools' cards.
fn emit(tx: &mut Transcript, p: &Value) -> Result<(), RpcError> {
    let s = |k: &str| p[k].as_str().unwrap_or_default().to_string();
    let ev = match p["type"].as_str().unwrap_or_default() {
        "text" => AgentEvent::Text(s("text")),
        "thinking" => AgentEvent::Thinking(s("text")),
        "notice" => AgentEvent::Notice(s("text")),
        "tool_call" => AgentEvent::ToolCall { id: s("id"), name: s("name"), input: p["input"].clone() },
        "tool_result" => AgentEvent::ToolResult { id: s("id"), text: s("text") },
        "tool_status" => AgentEvent::ToolStatus { id: s("id"), failed: p["failed"].as_bool().unwrap_or(false) },
        // A `session/compact` hook shortened the history: the card the
        // kernel's own compaction draws.
        "compacted" => AgentEvent::Compacted {
            pre_tokens: p["pre_tokens"].as_u64(),
            post_tokens: p["post_tokens"].as_u64(),
            summary: p["summary"].as_str().map(str::to_string),
            flagged: Vec::new(),
        },
        other => {
            return Err(RpcError::new(format!(
                "emit: no event type {other:?} (text, thinking, notice, tool_call, tool_result, tool_status, compacted)"
            )))
        }
    };
    tx.push(&ev);
    Ok(())
}

fn send(w: &mpsc::UnboundedSender<String>, v: &Value) -> Result<(), String> {
    w.send(v.to_string()).map_err(|_| "the TypeScript loop stopped listening".to_string())
}
