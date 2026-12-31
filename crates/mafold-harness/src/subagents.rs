//! Subagents: the `Agent` tool (ops 12-31, «Build it»).
//!
//! The model hands one task to a fresh copy of the loop, which works through
//! it in a context of its own and gives back only what it concluded: reading
//! forty files costs the main conversation a paragraph. Several asked for in
//! one step run at the same time ([`AT_ONCE`]).
//!
//! It is a plugin like any other, mounted by a host that wants it: the host
//! says what a subagent runs on ([`Subagents::runtime`]) and which plugins it
//! carries. Those never include this one, so a subagent has no `Agent` tool
//! and starts none of its own.
//!
//! - **On screen**: the card its call opened. Every tool a subagent uses is
//!   one line in it ([`AgentEvent::SubagentStep`]), its conclusion the result.
//! - **Stop**: a stopped turn drops the call, and the subagents with it,
//!   each with its request, its command and its `claude`.
//! - **The bill**: what they used is the turn's ([`HarnessPlugin::spent`]),
//!   counted as each step lands, so one that failed or was stopped still counts.

use std::any::Any;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use futures::stream::{self, BoxStream};
use futures::StreamExt;
use mafold_transcript::{step_line, AgentEvent, RunStats, Transcript};
use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::compact::Compact;
use crate::kernel::{self, Keep, TokenUsage, Tools, Turn, Unattended};
use crate::plugin::{HarnessPlugin, ToolSpec, TurnCtx};
use crate::runtime::{ChatEvent, ModelRuntime, ToolCall};

/// The tool's name: what Claude Code calls it, so models know it and the
/// reply draws it as a subagent's card.
pub const TOOL: &str = "Agent";

/// The flag both hosts mount it behind, read as the agent.
pub const FLAG: &str = "harnessSubagents";

/// How many run at the same time; the rest of a step's wait their turn.
pub const AT_ONCE: usize = 6;

/// The longest conclusion handed back, in characters.
const REPORT_CHARS: usize = 60_000;

const WHEN: &str = "## Subagents\n\
`Agent` hands a task to a subagent: a copy of you that starts with a clean context, works on its own with its own tools, and gives you back only its conclusion. \
Use it for work that means reading a lot to learn a little, and for parts of a job that don't depend on each other: ask for those in one step, and they run at the same time.\n\
- It knows nothing of this conversation. Say what you want, what you already know, where to look, and what to bring back.\n\
- Don't use it for what a call or two of your own would settle, and don't redo what you handed over.\n\
- Two that change the same files get in each other's way: give each its own.\n\
- The person sees that it ran, not what it told you: say what matters in your reply.";

const BRIEF: &str = "You are a subagent. Another agent gave you the task below and is waiting for your answer; it knows nothing of what you do meanwhile.\n\
- Do the task and nothing beyond it. Nobody can answer a question: where something is unclear, take the sensible reading and say which.\n\
- Your last message is all it gets. Put the conclusion there, with what backs it (file paths and lines, commands and what they printed, links), and say plainly what you couldn't do or didn't check.\n\
- Don't write to people or post in a chat: what is said to them is the other agent's to say.";

/// What a subagent runs on, given the messages it starts from (its task last)
/// and the tools it carries.
pub type MakeRuntime = Arc<dyn Fn(&[Value], &[ToolSpec]) -> Arc<dyn ModelRuntime> + Send + Sync>;

/// The `Agent` tool. See the module.
pub struct Subagents {
    /// A runtime of its own where one holds a conversation (a `claude`
    /// process); the turn's, shared, where a step is only a request.
    pub runtime: MakeRuntime,
    /// What a subagent carries: its tools and the instructions with them.
    pub plugins: Vec<Arc<dyn HarnessPlugin>>,
    /// As [`Turn::model`] and [`Turn::fallback`].
    pub model: Option<String>,
    pub fallback: Option<String>,
    /// As [`Compact::at_tokens`]; `None` = never compacted.
    pub compact_at: Option<u64>,
}

/// What the turn's subagents used, added to as each of their steps lands.
#[derive(Clone, Default)]
struct Meter(Arc<Mutex<Option<(TokenUsage, RunStats)>>>);

/// A subagent's runtime, with every step it finishes on the [`Meter`].
struct Metered {
    inner: Arc<dyn ModelRuntime>,
    meter: Meter,
}

impl ModelRuntime for Metered {
    fn label(&self) -> &'static str {
        self.inner.label()
    }
    fn configured_model(&self) -> Option<&str> {
        self.inner.configured_model()
    }
    fn turn_model(&self, model_override: Option<&str>) -> Option<String> {
        self.inner.turn_model(model_override)
    }
    fn step(&self, messages: Vec<Value>, tools: Option<Value>, want_usage: bool, model: Option<String>) -> BoxStream<'static, ChatEvent> {
        let meter = self.meter.clone();
        self.inner
            .step(messages, tools, want_usage, model)
            .inspect(move |ev| {
                if let ChatEvent::Done(m) = ev {
                    let mut held = meter.0.lock().unwrap_or_else(|e| e.into_inner());
                    let (usage, stats) = held.get_or_insert_with(Default::default);
                    usage.add(m);
                    stats.add_request(&m.stats);
                }
            })
            .boxed()
    }
}

struct Brief;

#[async_trait]
impl HarnessPlugin for Brief {
    fn id(&self) -> &'static str {
        "subagent-brief"
    }
    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        vec![BRIEF.into()]
    }
}

impl Subagents {
    /// One subagent, from its task to its conclusion; `Err` = what stopped it.
    async fn run(&self, ctx: &TurnCtx, id: String, task: String, steps: mpsc::UnboundedSender<(String, String)>, meter: Meter) -> Result<String, String> {
        let mut plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(Brief)];
        plugins.extend(self.plugins.iter().cloned());
        let tools = Tools::of(&plugins, ctx, &ctx.bot).await;
        let mut system = kernel::system_prompt(&plugins, ctx, []);
        let data = kernel::prepare(&plugins, ctx, &mut system).await?;
        let mut messages = vec![json!({ "role": "system", "content": system })];
        messages.extend(data.into_iter().map(|d| json!({ "role": "user", "content": d })));
        let from = messages.len();
        messages.push(json!({ "role": "user", "content": task }));

        let kept = Arc::new(Mutex::new(Vec::<Value>::new()));
        let keep: Keep = {
            let kept = kept.clone();
            Box::new(move |all| *kept.lock().unwrap_or_else(|e| e.into_inner()) = all)
        };
        let turn = Turn {
            ctx: ctx.clone(),
            runtime: Arc::new(Metered { inner: (self.runtime)(&messages, &tools.specs), meter }),
            plugins,
            tools,
            messages,
            model: self.model.clone(),
            fallback: self.fallback.clone(),
            // Stop drops the whole call; nobody speaks to a subagent.
            live: Arc::new(Unattended),
            stopped_line: String::new(),
            brain: false,
            bill: None,
            tap: Some(Arc::new(move |ev: &AgentEvent| {
                if let AgentEvent::ToolCall { name, input, .. } = ev {
                    let _ = steps.send((id.clone(), step_line(name, input)));
                }
            })),
            keep: Some(keep),
            compact: self.compact_at.map(|at_tokens| Compact { from, at_tokens }),
        };
        let mut frames = kernel::run(turn);
        while let Some(frame) = frames.next().await {
            frame?;
        }
        let kept = kept.lock().unwrap_or_else(|e| e.into_inner());
        let said = kept.iter().rev().take_while(|m| m["role"] == "assistant").find_map(|m| m["content"].as_str()).unwrap_or("").trim();
        if said.is_empty() {
            return Err("it ended without saying anything".into());
        }
        Ok(match said.char_indices().nth(REPORT_CHARS) {
            Some((at, _)) => format!("{}\n\n… (its answer was longer; the rest is cut)", &said[..at]),
            None => said.to_string(),
        })
    }
}

#[async_trait]
impl HarnessPlugin for Subagents {
    fn id(&self) -> &'static str {
        "subagents"
    }

    fn prompt_sections(&self, _ctx: &TurnCtx) -> Vec<String> {
        vec![WHEN.into()]
    }

    async fn tools(&self, _ctx: &TurnCtx) -> Vec<ToolSpec> {
        vec![ToolSpec {
            name: TOOL.into(),
            description: "Hand a self-contained task to a subagent, which works on it in a context of its own and returns its conclusion. Several in one step run at the same time.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "description": { "type": "string", "description": "The task in 3 to 6 words, for the person watching." },
                    "prompt": { "type": "string", "description": "The whole task: the goal, what you already know, where to look, what to bring back. It is all the subagent gets." }
                },
                "required": ["description", "prompt"]
            }),
            read_only: false,
        }]
    }

    fn new_turn(&self) -> Box<dyn Any + Send> {
        Box::new(Meter::default())
    }

    fn side_by_side(&self, _tool: &str) -> bool {
        true
    }

    fn spent(&self, state: &mut (dyn Any + Send)) -> Option<(TokenUsage, RunStats)> {
        state.downcast_ref::<Meter>()?.0.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    async fn execute(&self, ctx: &TurnCtx, state: &mut (dyn Any + Send), tx: &mut Transcript, call: &ToolCall) -> String {
        self.execute_all(ctx, state, tx, std::slice::from_ref(call)).await.pop().unwrap_or_default()
    }

    async fn execute_all(&self, ctx: &TurnCtx, state: &mut (dyn Any + Send), tx: &mut Transcript, calls: &[ToolCall]) -> Vec<String> {
        let meter = state.downcast_ref::<Meter>().cloned().unwrap_or_default();
        let (steps, mut heard) = mpsc::unbounded_channel::<(String, String)>();
        let mut tasks = Vec::with_capacity(calls.len());
        for (i, call) in calls.iter().enumerate() {
            let input: Value = serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
            let task = input["prompt"].as_str().unwrap_or("").trim().to_string();
            tx.push(&AgentEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), input });
            tasks.push((i, call.id.clone(), task));
        }
        let mut said = vec![String::new(); calls.len()];
        let mut running = stream::iter(tasks.into_iter().map(|(i, id, task)| {
            let (steps, meter) = (steps.clone(), meter.clone());
            async move {
                if task.is_empty() {
                    return (i, id, Err("it needs a `prompt`: the task, in full".to_string()));
                }
                let done = self.run(ctx, id.clone(), task, steps, meter).await;
                (i, id, done)
            }
        }))
        .buffer_unordered(AT_ONCE);
        loop {
            let done = tokio::select! {
                biased;
                Some((parent, text)) = heard.recv() => {
                    tx.push(&AgentEvent::SubagentStep { parent, text });
                    continue;
                }
                done = running.next() => done,
            };
            // What it did comes before what it concluded.
            while let Ok((parent, text)) = heard.try_recv() {
                tx.push(&AgentEvent::SubagentStep { parent, text });
            }
            let Some((i, id, done)) = done else { break };
            let failed = done.is_err();
            let text = done.unwrap_or_else(|why| format!("The subagent failed: {why}"));
            tx.push(&AgentEvent::ToolResult { id: id.clone(), text: text.clone() });
            tx.push(&AgentEvent::ToolStatus { id, failed });
            said[i] = text;
        }
        said
    }
}

/// A plugin lent to a subagent for looking things up: only its tools that
/// change nothing ([`ToolSpec::read_only`]), and none of what it does for the
/// turn itself — its data, its closing act. For a host whose plugins write to
/// the reply, to the room or to somebody's account.
pub struct Lent(pub Arc<dyn HarnessPlugin>);

#[async_trait]
impl HarnessPlugin for Lent {
    fn id(&self) -> &'static str {
        self.0.id()
    }
    async fn tools(&self, ctx: &TurnCtx) -> Vec<ToolSpec> {
        self.0.tools(ctx).await.into_iter().filter(|t| t.read_only).collect()
    }
    fn new_turn(&self) -> Box<dyn Any + Send> {
        self.0.new_turn()
    }
    fn side_by_side(&self, tool: &str) -> bool {
        self.0.side_by_side(tool)
    }
    async fn execute(&self, ctx: &TurnCtx, state: &mut (dyn Any + Send), tx: &mut Transcript, call: &ToolCall) -> String {
        self.0.execute(ctx, state, tx, call).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::TurnMsg;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    fn call(id: &str, name: &str, args: Value) -> ToolCall {
        ToolCall { id: id.into(), name: name.into(), arguments: args.to_string(), ..Default::default() }
    }

    fn msg(content: &str, calls: Vec<ToolCall>) -> TurnMsg {
        TurnMsg {
            content: content.into(),
            calls,
            input_tokens: 10,
            tokens: 2,
            stats: RunStats { input_tokens: Some(10), output_tokens: Some(2), ..Default::default() },
            ..Default::default()
        }
    }

    /// The main agent asks for `asks`, then answers. A subagent looks once
    /// and reports its task back; «hang» never answers, «break» is refused.
    #[derive(Default)]
    struct World {
        asks: Vec<ToolCall>,
        now: Arc<AtomicUsize>,
        most: Arc<AtomicUsize>,
        dropped: Arc<AtomicUsize>,
        seen: Arc<Mutex<Vec<(Vec<Value>, Value)>>>,
    }

    struct Gone(Arc<AtomicUsize>);
    impl Drop for Gone {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    impl ModelRuntime for World {
        fn label(&self) -> &'static str {
            "test"
        }
        fn step(&self, messages: Vec<Value>, tools: Option<Value>, _u: bool, _m: Option<String>) -> BoxStream<'static, ChatEvent> {
            self.seen.lock().unwrap().push((messages.clone(), tools.unwrap_or_default()));
            let sub = messages[0]["content"].as_str().is_some_and(|s| s.contains("You are a subagent"));
            let looked = messages.iter().any(|m| m["role"] == "tool");
            let task = messages.iter().find(|m| m["role"] == "user").and_then(|m| m["content"].as_str()).unwrap_or("").to_string();
            let (asks, now, most, dropped) = (self.asks.clone(), self.now.clone(), self.most.clone(), self.dropped.clone());
            Box::pin(async_stream::stream! {
                let m = match (sub, looked) {
                    (false, false) => msg("", asks),
                    (false, true) => msg("All done.", vec![]),
                    (true, false) => {
                        let _gone = Gone(dropped);
                        most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                        if task == "hang" { std::future::pending::<()>().await; }
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        now.fetch_sub(1, Ordering::SeqCst);
                        if task == "break" { yield ChatEvent::Failed("the model is down".into()); return; }
                        msg("", vec![call("l1", "Look", json!({ "file_path": "note.txt" }))])
                    }
                    (true, true) => msg(&format!("found: {task}"), vec![]),
                };
                if !m.content.is_empty() { yield ChatEvent::Text(m.content.clone()); }
                yield ChatEvent::Done(m);
            })
        }
    }

    struct Look;
    #[async_trait]
    impl HarnessPlugin for Look {
        fn id(&self) -> &'static str {
            "look"
        }
        async fn tools(&self, _ctx: &TurnCtx) -> Vec<ToolSpec> {
            let spec = |name: &str, read_only| ToolSpec { name: name.into(), description: String::new(), parameters: json!({ "type": "object" }), read_only };
            vec![spec("Look", true), spec("Send", false)]
        }
        async fn execute(&self, _c: &TurnCtx, _s: &mut (dyn Any + Send), tx: &mut Transcript, call: &ToolCall) -> String {
            tx.push(&AgentEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), input: serde_json::from_str(&call.arguments).unwrap() });
            tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: "seen".into() });
            "seen".into()
        }
    }

    struct Ledger(Arc<Mutex<Option<TokenUsage>>>);
    #[async_trait]
    impl crate::Settle for Ledger {
        async fn settle(&self, _ctx: &TurnCtx, _currency: &str, usage: TokenUsage) {
            *self.0.lock().unwrap() = Some(usage);
        }
    }

    struct Ran {
        events: Vec<AgentEvent>,
        kept: Vec<Value>,
        bill: Option<TokenUsage>,
        failed: Option<String>,
    }

    async fn drive(world: Arc<World>, live: Arc<dyn crate::Live>) -> Ran {
        let inner = world.clone();
        let agents = Subagents {
            runtime: Arc::new(move |_: &[Value], _| inner.clone() as Arc<dyn ModelRuntime>),
            plugins: vec![Arc::new(Lent(Arc::new(Look)))],
            model: None,
            fallback: None,
            compact_at: None,
        };
        let plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(agents)];
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let (events, kept, bill) = (Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(vec![])), Arc::new(Mutex::new(None)));
        let (e, k) = (events.clone(), kept.clone());
        let turn = Turn {
            ctx,
            runtime: world,
            plugins,
            tools,
            messages: vec![json!({ "role": "system", "content": "main" }), json!({ "role": "user", "content": "go" })],
            model: None,
            fallback: None,
            live,
            stopped_line: String::new(),
            brain: false,
            bill: Some(crate::Bill { currency: "m".into(), settle: Arc::new(Ledger(bill.clone())), prompt_chars: 0 }),
            tap: Some(Arc::new(move |ev: &AgentEvent| e.lock().unwrap().push(ev.clone()))),
            keep: Some(Box::new(move |all| *k.lock().unwrap() = all)),
            compact: None,
        };
        let mut failed = None;
        let mut frames = kernel::run(turn);
        while let Some(f) = frames.next().await {
            if let Err(e) = f { failed = Some(e); }
        }
        let (events, kept, bill) = (events.lock().unwrap().clone(), kept.lock().unwrap().clone(), *bill.lock().unwrap());
        Ran { events, kept, bill, failed }
    }

    fn agent(id: &str, task: &str) -> ToolCall {
        call(id, TOOL, json!({ "description": "look", "prompt": task }))
    }

    /// Asked for in one step they run at the same time; each answer lands on
    /// the call that asked for it, and what they used is on the turn's bill.
    #[tokio::test]
    async fn several_in_one_step_run_side_by_side() {
        let world = Arc::new(World { asks: vec![agent("a", "one"), agent("b", "two"), agent("c", "three")], ..Default::default() });
        let ran = drive(world.clone(), Arc::new(Unattended)).await;
        assert_eq!(ran.failed, None);
        assert_eq!(world.most.load(Ordering::SeqCst), 3, "all three at once");
        let answers: Vec<(&str, &str)> = ran.kept.iter().filter(|m| m["role"] == "tool").map(|m| (m["tool_call_id"].as_str().unwrap(), m["content"].as_str().unwrap())).collect();
        assert_eq!(answers, [("a", "found: one"), ("b", "found: two"), ("c", "found: three")]);
        for id in ["a", "b", "c"] {
            let at = |want: &dyn Fn(&AgentEvent) -> bool| ran.events.iter().position(want).unwrap();
            let step = at(&|e| matches!(e, AgentEvent::SubagentStep { parent, text } if parent == id && text.contains("Look")));
            let result = at(&|e| matches!(e, AgentEvent::ToolResult { id: i, .. } if i == id));
            assert!(step < result, "{id}: what it did, then what it said");
        }
        assert!(!ran.events.iter().any(|e| matches!(e, AgentEvent::ToolCall { name, .. } if name == "Look")), "its calls are not the main agent's");
        // Two steps of the main agent's, two of each subagent's.
        assert_eq!(ran.bill.unwrap(), TokenUsage { input_tokens: 80, output_tokens: 16, ..Default::default() });
        let stats = ran.events.iter().rev().find_map(|e| match e { AgentEvent::Stats(s) => Some(s.clone()), _ => None }).unwrap();
        assert_eq!((stats.input_tokens, stats.output_tokens, stats.model_requests, stats.tool_calls), (Some(80), Some(16), Some(8), Some(3)));
    }

    /// A clean context: its task and nothing of the conversation, only the
    /// lent plugin's read-only tool, and no `Agent` to start another with.
    #[tokio::test]
    async fn it_starts_clean_and_starts_none_of_its_own() {
        let world = Arc::new(World { asks: vec![agent("a", "one")], ..Default::default() });
        drive(world.clone(), Arc::new(Unattended)).await;
        let seen = world.seen.lock().unwrap();
        let (messages, tools) = seen.iter().find(|(m, _)| m[0]["content"].as_str().unwrap().contains("You are a subagent")).unwrap();
        assert_eq!(messages.len(), 2);
        assert_eq!(messages[1]["content"], "one");
        let names: Vec<&str> = tools.as_array().unwrap().iter().map(|t| t["function"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Look"]);
    }

    /// One that fails says why to the main agent, whose turn goes on; one
    /// asked for with no task never runs.
    #[tokio::test]
    async fn one_that_fails_leaves_the_others_and_the_turn() {
        let world = Arc::new(World { asks: vec![agent("a", "break"), agent("b", "two"), agent("c", " ")], ..Default::default() });
        let ran = drive(world, Arc::new(Unattended)).await;
        assert_eq!(ran.failed, None);
        let said = |id: &str| ran.kept.iter().find(|m| m["tool_call_id"] == id).unwrap()["content"].as_str().unwrap().to_string();
        assert!(said("a").contains("the model is down"), "{}", said("a"));
        assert_eq!(said("b"), "found: two");
        assert!(said("c").contains("prompt"), "{}", said("c"));
        assert!(ran.events.iter().any(|e| matches!(e, AgentEvent::ToolStatus { id, failed: true } if id == "a")));
        assert_eq!(ran.kept.last().unwrap()["content"], "All done.");
    }

    struct StopAfter(Duration, tokio::time::Instant);
    #[async_trait]
    impl crate::Live for StopAfter {
        fn is_cancelled(&self) -> bool {
            self.1.elapsed() >= self.0
        }
        async fn cancelled(&self) {
            tokio::time::sleep_until(self.1 + self.0).await
        }
        async fn boundary(&self) -> Vec<(Option<String>, Value)> {
            Vec::new()
        }
    }

    /// Stop ends them where they are, and what they had used is still billed.
    #[tokio::test]
    async fn stop_ends_them_all() {
        let world = Arc::new(World { asks: vec![agent("a", "hang"), agent("b", "two")], ..Default::default() });
        let ran = tokio::time::timeout(Duration::from_secs(5), drive(world.clone(), Arc::new(StopAfter(Duration::from_millis(400), tokio::time::Instant::now())))).await.expect("stopped");
        assert_eq!(ran.failed, None);
        assert_eq!(world.dropped.load(Ordering::SeqCst), 2, "nothing is left waiting on the model");
        assert_eq!(ran.bill.unwrap().input_tokens, 30, "the main agent's step and the two b took");
    }
}
