//! The loop: one turn, from the messages a host built to the reply's last
//! frame — both paths, the plain one (no tools: one completion, prose
//! streamed as it arrives) and the tool loop.
//!
//! What a host hands it is the whole of what differs between hosts: the model
//! messages it built from its history, the plugins and tools of the profile,
//! the turn's settled model, where Stop and mid-turn messages come from
//! ([`Live`]) and who settles the bill ([`Settle`]). The reply comes back as
//! [`Frame`]s — appends and rewrites of one transcript, the shape mafold-api's
//! dispatcher pushes as drafts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use futures::stream::BoxStream;
use futures::StreamExt;
use mafold_transcript::render::PrivateItem;
use mafold_transcript::{Advance, AgentEvent, RunStats, Tap, Transcript};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::compact::Compact;
use crate::plugin::{HarnessPlugin, Prepared, ToolSpec, TurnCtx};
use crate::runtime::{
    silence_is_askable, unrunnable_call, ChatEvent, ModelRuntime, TurnMsg, NO_VISIBLE_OUTPUT,
    OUTPUT_CAP_NO_ANSWER, PULSE_EVERY,
};

/// One frame of the reply, as the loop hands it to its host.
///
/// Almost always an APPEND: `text` goes after everything the loop said so
/// far. `rewrite = true` is the one thing an append-only stream cannot say —
/// "the reply now reads like THIS" — said when a step's void half is taken
/// back, when the open tool group's card took another step, and at the end of
/// a turn, to fold the working trail into a `{% mafold/trace %}` and heal the
/// markdown.
#[derive(Debug, Clone, Default)]
pub struct Frame {
    pub text: String,
    pub rewrite: bool,
    /// The turn honoured a Stop: it ended there, and says so (no text).
    pub stopped: bool,
    /// What someone said while the turn ran was just folded into it (`text`
    /// is the seam, `↩︎ …`). Their message is now the newest thing on the
    /// surface and the reply still being written sits ABOVE it, so the host
    /// moves the reply below it — the daemon does the same on
    /// `AgentEvent::Steered`. Or the agent itself just sent the room a message
    /// mid-turn ([`AgentEvent::Sent`], from the tool that sent it): the reply
    /// goes below that one the same way.
    pub steered: bool,
    /// Parts of the reply's cards only some readers may read (a failure's
    /// raw error and amounts), handed over once the reply is final.
    pub private: Vec<PrivateItem>,
    /// Paint this NOW: a tool's call opened, or its result landed. A host
    /// that batches narration behind a timer must not batch this with it —
    /// the daemon pushes every tool event the moment it happens
    /// (`Advance::Immediate`), and cards that wait for the next tick, or for
    /// the model's next step, are what makes a working bot look idle.
    pub immediate: bool,
}

impl Frame {
    pub fn append(text: impl Into<String>) -> Self {
        Self { text: text.into(), ..Self::default() }
    }

    /// Replace the whole reply so far with `full`.
    pub fn rewrite(full: impl Into<String>) -> Self {
        Self { text: full.into(), rewrite: true, ..Self::default() }
    }

    /// The turn ended on a Stop (no text).
    pub fn stopped() -> Self {
        Self { stopped: true, ..Self::default() }
    }

    /// Append `seam` — the steer just folded in — and move the reply below the
    /// message(s) it came from.
    pub fn steered(seam: impl Into<String>) -> Self {
        Self { text: seam.into(), steered: true, ..Self::default() }
    }

    /// Hand over the private parts of cards in the reply (no text).
    pub fn private(items: Vec<PrivateItem>) -> Self {
        Self { private: items, ..Self::default() }
    }
}

/// A model turn's priced token usage — summed across the turn's rounds, so a
/// metered turn is ONE ledger line for the whole reply (native-harness-v1
/// §7.1).
///
/// The provider's own counts, in its own dialect: whether the cache reads and
/// writes are inside `input_tokens` (OpenAI, DeepSeek) or beside it
/// (Anthropic, as mafold-router forwards it) is a fact about the vendor, which
/// the host prices by — an OpenAI-shaped stream can't say which it is.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// The prompt cache. Until 12-02 a turn carried input and output only, and
    /// @claude, which re-reads its whole conversation from cache on every
    /// call, billed about a fifth of what its replies cost.
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

impl TokenUsage {
    /// Add one completion's usage to the turn's.
    pub fn add(&mut self, m: &TurnMsg) {
        self.input_tokens += m.input_tokens;
        self.output_tokens += m.tokens;
        self.cache_read_tokens += m.stats.cache_read_tokens.unwrap_or(0);
        self.cache_write_tokens += m.stats.cache_write_tokens.unwrap_or(0);
    }

    /// Add what a plugin's tools used ([`HarnessPlugin::spent`]).
    pub fn plus(&mut self, more: &TokenUsage) {
        self.input_tokens += more.input_tokens;
        self.output_tokens += more.output_tokens;
        self.cache_read_tokens += more.cache_read_tokens;
        self.cache_write_tokens += more.cache_write_tokens;
    }
}

/// Where a running turn hears from the people it runs for: a Stop, and what
/// they said while it worked.
#[async_trait]
pub trait Live: Send + Sync {
    /// Has someone pressed Stop?
    fn is_cancelled(&self) -> bool;

    /// Resolves when someone presses Stop — selected against every pending
    /// provider and tool future, so a Stop does not wait for one to say
    /// something.
    async fn cancelled(&self);

    /// Everything that reached the turn since its last boundary, as the `user`
    /// messages the model reads next — and, for each, the seam drawn into the
    /// visible reply (`None`: nothing to draw — background nobody said to the
    /// agent, or a host that draws the seam itself).
    async fn boundary(&self) -> Vec<(Option<String>, Value)>;

    /// Is something said TO the agent waiting for the next boundary — words a
    /// turn ending on its answer now would never read? A host that answers
    /// them in the same reply says yes (flag `draftMove`), and the answer is
    /// not the end of the turn: one more round reads them. Background alone
    /// is nobody asking anything. Without it the turn ends on its answer, and
    /// what was said is the host's follow-up.
    async fn words_waiting(&self) -> bool {
        false
    }
}

/// A turn nobody is attached to — a test, a probe: nothing to steer, nothing
/// to stop.
pub struct Unattended;

#[async_trait]
impl Live for Unattended {
    fn is_cancelled(&self) -> bool {
        false
    }
    async fn cancelled(&self) {
        std::future::pending::<()>().await
    }
    async fn boundary(&self) -> Vec<(Option<String>, Value)> {
        Vec::new()
    }
}

/// Settles a metered turn: called once, last, with the whole turn's usage.
#[async_trait]
pub trait Settle: Send + Sync {
    async fn settle(&self, ctx: &TurnCtx, currency: &str, usage: TokenUsage);
}

/// Who pays for this turn, in what — the currency the host's billing gate
/// allowed — and the prompt's rough size, for the estimate a turn falls back
/// to when the provider reported no usage at all (stream died early).
pub struct Bill {
    pub currency: String,
    pub settle: Arc<dyn Settle>,
    pub prompt_chars: usize,
}

/// Which tools exist THIS turn, and which plugin answers each name.
pub struct Tools {
    pub specs: Vec<ToolSpec>,
    pub route: HashMap<String, usize>,
}

impl Tools {
    /// Ask every plugin. First registration wins; a collision is a wiring bug
    /// worth a log line, not a crash.
    pub async fn of(plugins: &[Arc<dyn HarnessPlugin>], ctx: &TurnCtx, bot: &str) -> Self {
        Self::from_offers(plugins, Self::offers(plugins, ctx).await, bot)
    }

    /// What each plugin offers this turn, one entry per plugin in profile
    /// order — asked once, for a host that weighs the plugins before it
    /// settles which of them the turn carries.
    pub async fn offers(plugins: &[Arc<dyn HarnessPlugin>], ctx: &TurnCtx) -> Vec<Vec<ToolSpec>> {
        let mut offers = Vec::with_capacity(plugins.len());
        for p in plugins {
            offers.push(p.tools(ctx).await);
        }
        offers
    }

    /// The turn's tools from what each plugin offered ([`Self::offers`]: one
    /// entry per plugin, same order). First registration wins, as in
    /// [`Self::of`].
    pub fn from_offers(plugins: &[Arc<dyn HarnessPlugin>], offers: Vec<Vec<ToolSpec>>, bot: &str) -> Self {
        let mut specs: Vec<ToolSpec> = Vec::new();
        let mut route: HashMap<String, usize> = HashMap::new();
        for (idx, (p, offered)) in plugins.iter().zip(offers).enumerate() {
            for spec in offered {
                if route.contains_key(&spec.name) {
                    tracing::warn!(
                        "harness({}): duplicate tool '{}' from plugin '{}' ignored",
                        bot, spec.name, p.id()
                    );
                    continue;
                }
                route.insert(spec.name.clone(), idx);
                specs.push(spec);
            }
        }
        Self { specs, route }
    }
}

/// The turn's system message: every plugin's sections in profile order, then
/// the host's own notes (who pays is the billing strategy's fact, not a
/// plugin's), blank lines between.
pub fn system_prompt(
    plugins: &[Arc<dyn HarnessPlugin>],
    ctx: &TurnCtx,
    notes: impl IntoIterator<Item = String>,
) -> String {
    let sections: Vec<String> = plugins
        .iter()
        .flat_map(|p| p.prompt_sections(ctx))
        .chain(notes)
        .filter(|s| !s.trim().is_empty())
        .collect();
    sections.join("\n\n")
}

/// Every plugin's per-turn snapshot: instructions go onto `system`, retrieved
/// data comes back to ride ahead of the history as its own messages.
pub async fn prepare(
    plugins: &[Arc<dyn HarnessPlugin>],
    ctx: &TurnCtx,
    system: &mut String,
) -> Result<Vec<String>, String> {
    Ok(apply_prepared(system, prepare_each(plugins, ctx).await?))
}

/// Every plugin's per-turn snapshot, one per plugin in profile order — taken
/// once, for a host that weighs the plugins before it settles which of them
/// the turn carries ([`apply_prepared`] then lays out the ones it keeps).
pub async fn prepare_each(plugins: &[Arc<dyn HarnessPlugin>], ctx: &TurnCtx) -> Result<Vec<Prepared>, String> {
    let mut each = Vec::with_capacity(plugins.len());
    for plugin in plugins {
        each.push(plugin.prepare(ctx).await?);
    }
    Ok(each)
}

/// Snapshots onto the turn ([`prepare`]): instructions onto `system`, the
/// retrieved data back, to ride ahead of the history.
pub fn apply_prepared(system: &mut String, each: Vec<Prepared>) -> Vec<String> {
    let mut prepared_data = Vec::new();
    for prepared in each {
        for section in prepared.instructions { system.push_str("\n\n"); system.push_str(&section); }
        prepared_data.extend(prepared.data);
    }
    prepared_data
}

/// One turn, everything settled.
pub struct Turn {
    pub ctx: TurnCtx,
    pub runtime: Arc<dyn ModelRuntime>,
    pub plugins: Vec<Arc<dyn HarnessPlugin>>,
    pub tools: Tools,
    /// System, prepared data and history, as the model reads them.
    pub messages: Vec<Value>,
    /// The turn's model — already through the host's billing gate. `None` =
    /// the runtime's own default.
    pub model: Option<String>,
    /// Who may answer if this turn's model is refused for quota.
    pub fallback: Option<String>,
    pub live: Arc<dyn Live>,
    /// The line a Stop leaves at the end of the reply, in the reader's
    /// language.
    pub stopped_line: String,
    /// Read the running reply as the brain card does (`Transcript::set_brain`,
    /// flag `brainCard`): the trail in one live box, folded over the answer at
    /// the end. Only the tool loop has a trail, and never a quiet reply.
    pub brain: bool,
    /// `None` = nobody is charged for this turn.
    pub bill: Option<Bill>,
    /// A host that draws the reply from the events themselves (mafold-cli's
    /// daemon) hears every one the loop writes, and a broken step's text
    /// taken back as [`AgentEvent::TextRewind`]. `None` = the host reads the
    /// frames (mafold-api).
    pub tap: Option<Tap>,
    /// A host that keeps the conversation itself (mafold-cli's session file)
    /// gets it back once, as the turn leaves it: the messages it was handed,
    /// the steps and tool results that followed, and the answer. `None` = the
    /// host rebuilds history from the chat every turn (mafold-api).
    pub keep: Option<Keep>,
    /// A host that keeps the conversation itself and runs long turns
    /// (mafold-cli) lets the loop summarize its older part when it grows too
    /// long ([`crate::compact`]). `None` = never (mafold-api rebuilds history
    /// from the chat every turn).
    pub compact: Option<Compact>,
}

/// See [`Turn::keep`].
pub type Keep = Box<dyn FnOnce(Vec<Value>) + Send>;

/// The frame that brings the host's copy of the reply — `sent` — up to
/// `now`, the transcript's latest snapshot; `sent` becomes `now`. The new tail
/// when the reply only grew (narration, a group's first step); the whole reply
/// when something already on screen changed — the open tool group's card took
/// another step, or the finished reply folded. Nothing when they are equal.
fn catch_up(sent: &mut String, now: String) -> Option<Frame> {
    if now == *sent {
        return None;
    }
    let frame = match now.strip_prefix(sent.as_str()) {
        Some(tail) => Frame::append(tail),
        None => Frame::rewrite(now.as_str()),
    };
    *sent = now;
    Some(frame)
}

/// Draw what the model thought in the step under way ([`ChatEvent::Thinking`],
/// held until now) — ONE folded `{% mafold/thinking %}` in front of whatever
/// the step says or does next, the way Claude Code's thinking reads. Nothing
/// readable → nothing drawn: even an empty push closes the narration before
/// it. Says whether it drew.
pub(crate) fn draw_thought(tx: &mut Transcript, thought: &mut String) -> bool {
    let t = std::mem::take(thought);
    if t.trim().is_empty() {
        return false;
    }
    tx.push(&AgentEvent::Thinking(t));
    true
}

/// A call's arguments as they go back to the model on the next step: as it
/// wrote them when they are a JSON object, else `{}`. Such a call never ran
/// ([`unrunnable_call`]) and the tool message after it says why — but sent
/// back as written, the whole request is refused: Google 400s
/// (`INVALID_ARGUMENT`) a request carrying a tool call whose arguments aren't
/// a JSON object, `""` included. 2026-11-21, Mafold Free on Gemma 4: two turns
/// in a row ended there, before the model could read why and call again.
fn replayed_arguments(raw: &str) -> &str {
    match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(_)) => raw,
        _ => "{}",
    }
}

pub(crate) fn assistant_value(m: &TurnMsg) -> Value {
    let mut o = json!({ "role": "assistant", "content": m.content });
    if !m.calls.is_empty() {
        o["tool_calls"] = json!(m
            .calls
            .iter()
            .map(|c| {
                let mut call = json!({
                    "id": c.id, "type": "function",
                    "function": { "name": c.name, "arguments": replayed_arguments(&c.arguments) }
                });
                if let Some(obj) = call.as_object_mut() {
                    for (k, v) in &c.extra {
                        obj.entry(k.clone()).or_insert_with(|| v.clone());
                    }
                }
                call
            })
            .collect::<Vec<_>>());
    }
    if !m.reasoning.is_empty() {
        o["reasoning_details"] = json!(m.reasoning);
    }
    // Even empty: the key is what DeepSeek checks (`TurnMsg::reasoning_content`).
    if let Some(r) = &m.reasoning_content {
        o["reasoning_content"] = json!(r);
    }
    if let Some(e) = &m.extra_content {
        o["extra_content"] = e.clone();
    }
    o
}

/// Run the turn. A turn with no tools is one completion, its prose streamed
/// as it arrives; otherwise the tool loop. Either way the stream ends on a
/// failure (`Err`, after whatever the turn had already shown) or the finished
/// reply.
pub fn run(turn: Turn) -> BoxStream<'static, Result<Frame, String>> {
    if turn.tools.specs.is_empty() {
        plain(turn)
    } else {
        tool_loop(turn)
    }
}

/// No tools: one completion, prose streamed as it arrives, then the same
/// result details the tool loop stamps.
fn plain(turn: Turn) -> BoxStream<'static, Result<Frame, String>> {
    let Turn { ctx, runtime, plugins, messages, model: model_override, fallback, live, stopped_line, bill, tap, keep, .. } = turn;
    // A reply that shows no working, when a plugin asks for one.
    let quiet = plugins.iter().any(|p| p.quiet(&ctx));
    let mut messages = messages;
    let mut keep = keep;
    let s = async_stream::stream! {
        // The completion's whole text, for a host that keeps the
        // conversation ([`Turn::keep`]).
        let mut answer = String::new();
        // Chars streamed, so a metered turn whose provider never sent
        // usage still produces a bill instead of a free ride.
        let mut out_chars = 0usize;
        let mut usage = TokenUsage::default();
        let mut tx = if quiet { Transcript::new().quiet() } else { Transcript::new() };
        if let Some(t) = &tap { tx.set_tap(t.clone()); }
        let mut stats = RunStats {
            run_id: Some(ctx.draft_id.unwrap_or_else(Uuid::new_v4).to_string()),
            model: ctx.model.clone(),
            started_at_ms: Some(mafold_transcript::stats::now_ms()),
            ..Default::default()
        };
        tx.push(&AgentEvent::Stats(stats.clone()));
        // A toolless turn has ONE boundary — before its single model
        // call — so anything the person said between the trigger and
        // now rides along here. What arrives later stays in the
        // mailbox and becomes the follow-up turn (the dispatcher runs
        // the leftovers when this one ends). Never a second parallel
        // reply, never dropped.
        // One move for the whole batch: every message in it is already
        // stored, so a single re-open lands below all of them.
        let mut seamed = false;
        for (seam, content) in live.boundary().await {
            if let Some(seam) = seam {
                tx.push(&AgentEvent::Steered(seam));
                seamed = true;
            }
            messages.push(json!({ "role": "user", "content": content }));
        }
        if seamed { yield Ok(Frame::steered(tx.take_committed())); }
        let mut stopped = false;
        let mut failed: Option<String> = None;
        // The model this turn is on NOW — the settled one, until a
        // quota refusal hands it to the profile's declared stand-in.
        let mut step_model = model_override.clone();
        let mut switched = false;
        // Up to two attempts: a completion that says NOTHING (no text,
        // no failure) is asked again once — with [`NO_VISIBLE_OUTPUT`]
        // in its place, the tool loop's question, not the same request
        // resent: a model that ended its turn silent on a prompt ends it
        // silent on that prompt again. A refusal isn't asked. A second
        // silence fails the turn (below), never a blank bubble. A switch
        // to the stand-in is not an attempt: it got no answer at all.
        let mut attempt = 0;
        let mut stop_reason: Option<String> = None;
        while attempt < 2 {
            if live.is_cancelled() { stopped = true; break; }
            let mut produced = false;
            let mut refused: Option<(String, Option<i64>, String)> = None;
            let mut chat = runtime.step(messages.clone(), None, true, step_model.clone());
            // The reply as it stood before this step said anything —
            // what a [`ChatEvent::Restart`] puts back — and what the step
            // has said since, for a tap to take back.
            let mut before_step: Option<(Transcript, usize)> = None;
            let mut step_text = String::new();
            // What it thought, held until it says something (or the step
            // ends) — it is drawn in front of that, never after.
            let mut thought = String::new();
            loop {
                let ev = tokio::select! {
                    biased;
                    _ = live.cancelled() => { stopped = true; break; }
                    ev = chat.next() => match ev { Some(ev) => ev, None => break },
                };
                match ev {
                    ChatEvent::Thinking(t) => thought.push_str(&t),
                    ChatEvent::Text(t) => {
                        if before_step.is_none() {
                            before_step = Some((tx.clone(), out_chars));
                        }
                        draw_thought(&mut tx, &mut thought);
                        produced |= !t.trim().is_empty();
                        out_chars += t.len();
                        if tap.is_some() { step_text.push_str(&t); }
                        tx.push(&AgentEvent::Text(t));
                        tx.seal();
                        yield Ok(Frame::append(tx.take_committed()));
                    }
                    ChatEvent::Restart => {
                        thought.clear();
                        if let Some((kept, chars)) = before_step.take() {
                            if let Some(t) = &tap { t(&AgentEvent::TextRewind(std::mem::take(&mut step_text))); }
                            tx = kept;
                            out_chars = chars;
                            produced = false;
                            // Every delta so far was committed text, so
                            // what the reader holds without this step's
                            // is exactly the content before it.
                            yield Ok(Frame::rewrite(tx.content()));
                        }
                    }
                    ChatEvent::Pulse => yield Ok(Frame::append(String::new())),
                    ChatEvent::Ran(ev) => {
                        if before_step.is_none() {
                            before_step = Some((tx.clone(), out_chars));
                        }
                        draw_thought(&mut tx, &mut thought);
                        tx.push(&ev);
                        tx.seal();
                        yield Ok(Frame::append(tx.take_committed()));
                    }
                    ChatEvent::Failed(e) => {
                        failed = Some(e);
                        break;
                    }
                    ChatEvent::QuotaExhausted { kind, resets_at, detail } => {
                        tracing::warn!("harness({}): quota refused on {:?}: {detail}", ctx.bot, step_model);
                        refused = Some((kind, resets_at, detail));
                        break;
                    }
                    ChatEvent::Done(m) => {
                        // Thought, then said nothing: still what it did.
                        draw_thought(&mut tx, &mut thought);
                        produced |= !m.content.trim().is_empty();
                        if keep.is_some() { answer = m.content.clone(); }
                        stop_reason = m.stop_reason.clone();
                        usage.add(&m);
                        stats.add_request(&m.stats);
                    }
                }
            }
            if let Some((kind, resets_at, detail)) = refused {
                let stand_in = if switched { None } else { fallback.clone() };
                match stand_in {
                    Some(to) => {
                        // Someone answers after all: the notice says
                        // who, and when the refused window lifts.
                        tx.push(&AgentEvent::RateLimited {
                            kind,
                            resets_at,
                            status: "rejected".into(),
                            fallback: Some(to.clone()),
                        });
                        tx.seal();
                        let out = tx.take_committed();
                        if !out.is_empty() { yield Ok(Frame::append(out)); }
                        // The result stamp names the model that
                        // actually answered, not the one refused.
                        stats.model = Some(to.clone());
                        step_model = Some(to);
                        switched = true;
                        continue;
                    }
                    // Nothing may stand in: the turn didn't run, and
                    // says so the one way such a turn does — the
                    // dispatcher's failure card, with the window and
                    // when it lifts. Not billed, like any failure.
                    None => {
                        failed = Some(mafold_transcript::failure::quota_refused(&detail, &kind, resets_at));
                        break;
                    }
                }
            }
            if stopped || failed.is_some() || produced {
                break;
            }
            if !silence_is_askable(stop_reason.as_deref()) {
                attempt = 2;
                break;
            }
            tracing::info!(
                "harness({}): empty completion (attempt {attempt}, stop_reason {stop_reason:?}), asking once more",
                ctx.bot
            );
            attempt += 1;
            if attempt < 2 {
                messages.push(json!({ "role": "user", "content": NO_VISIBLE_OUTPUT }));
            }
        }
        // Asked twice, nothing twice: a turn that didn't answer. The
        // dispatcher used to discard the empty draft, so the person who
        // asked got no bubble at all.
        if !stopped && failed.is_none() && attempt >= 2 {
            failed = Some(format!(
                "{} (stop_reason: {})",
                mafold_transcript::failure::empty_reply(step_model.as_deref().unwrap_or("the model")),
                stop_reason.as_deref().unwrap_or("not reported"),
            ));
        }
        if let Some(e) = failed {
            if let Some(k) = keep.take() { k(messages); }
            // A failed stream is not billed — same rule the @claude
            // path has always had.
            yield Err(e);
            return;
        }
        if let Some(k) = keep.take() {
            if !answer.trim().is_empty() {
                messages.push(json!({ "role": "assistant", "content": answer }));
            }
            k(std::mem::take(&mut messages));
        }
        if stopped {
            tx.seal();
            tx.push_raw(&stopped_line);
        } else if out_chars > 0 {
            // A statistics stamp must not turn an empty answer into a
            // non-empty one and suppress the driver's empty-turn
            // handling.
            tx.push(&AgentEvent::Stats(stats));
            tx.push(&AgentEvent::Done { duration_ms: None, cost_usd: None, tokens: None });
        }
        let out = tx.take_committed();
        if !out.is_empty() { yield Ok(Frame::append(out)); }
        // The finished shape: healed markdown (one odd backtick must
        // not un-render everything after it). Nothing to fold on this
        // path, so the rewrite goes out only when a byte changed.
        let finished = tx.finish_folded();
        if finished != tx.content() { yield Ok(Frame::rewrite(finished)); }
        if stopped { yield Ok(Frame::stopped()); }
        // A stopped turn is settled too: the tokens it burned were
        // real. Only a FAILED stream (above) goes unbilled.
        if let Some(bill) = bill {
            // Only when the provider said nothing at all: an estimate is the
            // whole prompt, and a cache count beside it would bill it twice.
            if usage == TokenUsage::default() {
                usage.output_tokens = (out_chars / 4) as u64;
                usage.input_tokens = (bill.prompt_chars / 4) as u64;
            }
            bill.settle.settle(&ctx, &bill.currency, usage).await;
        }
    };
    Box::pin(s)
}

/// The tool loop: the model's step, the tools it called, again — until it
/// answers without calling one, or someone presses Stop.
fn tool_loop(turn: Turn) -> BoxStream<'static, Result<Frame, String>> {
    let Turn { ctx, runtime, plugins, tools, messages, model: model_override, fallback, live, stopped_line, brain, bill, tap, keep, compact } = turn;
    let quiet = plugins.iter().any(|p| p.quiet(&ctx));
    let mut messages = messages;
    let mut keep = keep;
    let route = tools.route;
    let label = runtime.label();
    let tools_wire: Value = Value::Array(tools.specs.iter().map(|s| s.wire()).collect());

    let s = async_stream::stream! {
        let started = Instant::now();
        // Read the way the daemon reads it: as SNAPSHOTS, the open tool
        // group included (`Transcript::snapshot`). Consecutive calls with
        // no words between them are one group however many rounds they
        // span, and that one card grows step by step on screen — the
        // daemon's "Ran 10 shell commands", not ten "Ran 1 tool" pills.
        // `sent` is what the dispatcher holds; [`catch_up`] says the
        // difference.
        let mut tx = if quiet { Transcript::new().quiet() } else { Transcript::new() };
        tx.set_brain(brain && !quiet);
        // What a tool writes while it runs, heard as it writes it. `tx` is
        // the tool's until it returns, so without this its call card would
        // reach the person together with its result — a minute late, for a
        // tool that runs for a minute. The host's own tap hears everything,
        // as before.
        let (heard, mut hearing) = tokio::sync::mpsc::unbounded_channel::<AgentEvent>();
        let listening = Arc::new(AtomicBool::new(false));
        {
            let (host, listening) = (tap.clone(), listening.clone());
            tx.set_tap(Arc::new(move |ev: &AgentEvent| {
                if let Some(t) = &host { t(ev); }
                if listening.load(Ordering::Relaxed) { let _ = heard.send(ev.clone()); }
            }));
        }
        let mut sent = String::new();
        let mut stats = RunStats {
            run_id: Some(ctx.draft_id.unwrap_or_else(Uuid::new_v4).to_string()),
            model: ctx.model.clone(),
            started_at_ms: Some(mafold_transcript::stats::now_ms()),
            ..Default::default()
        };
        tx.push(&AgentEvent::Stats(stats.clone()));
        let mut states: Vec<Box<dyn std::any::Any + Send>> =
            plugins.iter().map(|p| p.new_turn()).collect();
        // Summed across rounds so a metered turn is ONE ledger line for the
        // whole reply, not one per model call (native-harness-v1 §7.1).
        let mut usage = TokenUsage::default();
        let mut executed_calls = 0u64;
        let mut last_prose = String::new();
        let mut stopped = false;
        let mut failed: Option<String> = None;
        let mut step_model = model_override.clone();
        let mut switched = false;
        // A silent stop was asked about since the last tool round (once per
        // stretch, like Claude Code).
        let mut asked = false;
        // Where the turn's own words are, while they are a message of their
        // own (a compaction may fold them into its summary): the last
        // message the turn was handed.
        let mut words = messages.len().checked_sub(1);
        // Those words once a compaction folded them away: every later
        // compaction puts them beside its summary again, word for word.
        let mut carried: Option<Value> = None;
        // A step refused as too long was compacted for once already, with
        // no step since: refused again, the turn fails.
        let mut squeezed = false;

        // No step limit, like Claude Code: the turn ends when the model
        // stops calling tools, or when someone presses Stop. There used to
        // be ten rounds, the last one sent with the tools silently taken
        // away "so the turn ends on a sentence" — and on 2026-10-27
        // (conv df712566) @claude, nine rounds into polling a build on the
        // owner's machine, found its tools gone with no word why, thought,
        // and stopped without a word; asked again, still toolless, the
        // same. The person got "It answered with nothing" for a turn that
        // had done the work.
        'rounds: loop {
            if live.is_cancelled() { stopped = true; break; }
            // THE boundary. What the person said while the tools ran
            // lands here — after the work that already happened, before
            // the model's next step — which is exactly where the daemon's
            // PostToolUse hook delivers a correction. Shown in the
            // transcript as a seam (`↩︎ …`), so the reply reads as
            // corrected rather than as a model changing its mind on its
            // own; and appended to the request as the person's words, so
            // the model actually reads it. The seam's delta also tells the
            // dispatcher to move the reply below what they said.
            let mut seamed = false;
            for (seam, content) in live.boundary().await {
                if let Some(seam) = seam {
                    tx.push(&AgentEvent::Steered(seam));
                    seamed = true;
                }
                messages.push(json!({ "role": "user", "content": content }));
            }
            if seamed {
                // Always one frame that says so, even with nothing new to
                // draw: it is what moves the reply below their message.
                let mut d = catch_up(&mut sent, tx.snapshot()).unwrap_or_else(|| Frame::append(String::new()));
                d.steered = true;
                yield Ok(d);
            }
            // Stop is also selected against pending model/tool futures,
            // so it does not depend on another provider chunk arriving.
            if live.is_cancelled() {
                stopped = true;
                break;
            }
            // One step — asked again, in the SAME round, only when a quota
            // refusal hands the turn to the declared stand-in. Every later
            // round then starts on the stand-in (`step_model`): asking the
            // refused model again each round would stamp a notice per round
            // and pay for a refused request every time.
            let mut too_long: Option<String> = None;
            let turn = loop {
                let mut chat = runtime.step(messages.clone(), Some(tools_wire.clone()), true, step_model.clone());
                let mut turn: Option<TurnMsg> = None;
                let mut refused: Option<(String, Option<i64>, String)> = None;
                // The transcript before this step said anything — what a
                // [`ChatEvent::Restart`] puts back. Only text (and the
                // thinking drawn in front of it) moves it mid-step; tool
                // calls land after the step is whole.
                let mut before_step: Option<Transcript> = None;
                // What the step has said since, for a tap to take back.
                let mut step_text = String::new();
                // What it thought, held until it says something or the step
                // is whole — drawn in front of that, never after.
                let mut thought = String::new();
                loop {
                    let ev = tokio::select! {
                        biased;
                        _ = live.cancelled() => { stopped = true; break 'rounds; }
                        ev = chat.next() => match ev { Some(ev) => ev, None => break },
                    };
                    match ev {
                        ChatEvent::Thinking(t) => thought.push_str(&t),
                        ChatEvent::Text(t) => {
                            if before_step.is_none() {
                                before_step = Some(tx.clone());
                            }
                            // A snapshot only when something was committed:
                            // narration lands in batches, and recomputing
                            // the whole reply per token would be the cost
                            // of an O(n²) stream for nothing.
                            let before = tx.content().len();
                            draw_thought(&mut tx, &mut thought);
                            if tap.is_some() { step_text.push_str(&t); }
                            tx.push(&AgentEvent::Text(t));
                            if tx.content().len() != before {
                                if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(d); }
                            }
                        }
                        ChatEvent::Restart => {
                            thought.clear();
                            if let Some(kept) = before_step.take() {
                                if let Some(t) = &tap { t(&AgentEvent::TextRewind(std::mem::take(&mut step_text))); }
                                tx = kept;
                                // Shorter than what was sent ⇒ a rewrite.
                                if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(d); }
                            }
                        }
                        ChatEvent::Pulse => yield Ok(Frame::append(String::new())),
                        // At once, as the kernel's own calls are painted.
                        ChatEvent::Ran(ev) => {
                            if before_step.is_none() {
                                before_step = Some(tx.clone());
                            }
                            draw_thought(&mut tx, &mut thought);
                            tx.push(&ev);
                            if let Some(d) = catch_up(&mut sent, tx.snapshot()) {
                                yield Ok(Frame { immediate: true, ..d });
                            }
                        }
                        // Refused as too long for the model's window: compacted
                        // below and asked again, once.
                        ChatEvent::Failed(e) if compact.is_some() && !squeezed && crate::compact::overflowed(&e) => {
                            too_long = Some(e);
                            break;
                        }
                        ChatEvent::Failed(e) => {
                            failed = Some(e);
                            break 'rounds;
                        }
                        ChatEvent::QuotaExhausted { kind, resets_at, detail } => {
                            tracing::warn!("harness({}): quota refused on {:?}: {detail}", ctx.bot, step_model);
                            refused = Some((kind, resets_at, detail));
                            break;
                        }
                        ChatEvent::Done(m) => {
                            // On screen now, while the calls it led to run —
                            // they land after it.
                            if draw_thought(&mut tx, &mut thought) {
                                if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(d); }
                            }
                            turn = Some(m);
                        }
                    }
                }
                if too_long.is_some() {
                    break None;
                }
                let Some((kind, resets_at, detail)) = refused else { break turn };
                let stand_in = if switched { None } else { fallback.clone() };
                match stand_in {
                    Some(to) => {
                        tx.seal();
                        tx.push(&AgentEvent::RateLimited {
                            kind,
                            resets_at,
                            status: "rejected".into(),
                            fallback: Some(to.clone()),
                        });
                        if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(d); }
                        stats.model = Some(to.clone());
                        step_model = Some(to);
                        switched = true;
                    }
                    // Nobody may stand in: the turn fails like any other —
                    // see the simple loop.
                    None => {
                        failed = Some(mafold_transcript::failure::quota_refused(&detail, &kind, resets_at));
                        break 'rounds;
                    }
                }
            };
            if let (Some(e), Some(c)) = (too_long.take(), compact.as_ref()) {
                tracing::info!("harness({}): step refused as too long — compacting ({e})", ctx.bot);
                let squeeze = squeeze(runtime.as_ref(), &mut messages, c, &mut words, &mut carried, step_model.clone());
                let done = tokio::select! {
                    biased;
                    _ = live.cancelled() => { stopped = true; break 'rounds; }
                    done = squeeze => done,
                };
                match done {
                    Ok(summary) => {
                        tx.push(&AgentEvent::Compacted { pre_tokens: None, post_tokens: None, summary: Some(summary), flagged: Vec::new() });
                        if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(Frame { immediate: true, ..d }); }
                        squeezed = true;
                        continue 'rounds;
                    }
                    Err(why) => {
                        failed = Some(format!("{e} — and compacting the conversation to fit didn't work: {why}"));
                        break 'rounds;
                    }
                }
            }
            let Some(turn) = turn else {
                failed = Some(format!("{label}: stream ended with no message"));
                break;
            };
            squeezed = false;
            // What this step's request read: past the host's mark, the
            // conversation is compacted before the next step.
            let read = turn.stats.context_used_tokens.or(turn.stats.input_tokens).unwrap_or(turn.input_tokens);
            stats.add_request(&turn.stats);
            usage.add(&turn);
            if !turn.content.trim().is_empty() {
                last_prose = turn.content.clone();
            }

            // No tool calls = the model is done talking to the platform
            // and has answered the user.
            if turn.calls.is_empty() {
                let silent = turn.content.trim().is_empty();
                // …unless the cap stopped it before it said anything: that
                // is no answer, and an empty reply is discarded without a
                // word. Fail the turn so the shared note says what happened.
                if turn.truncated && silent {
                    failed = Some(format!(
                        "{label}: {OUTPUT_CAP_NO_ANSWER} — the model spent its whole output cap ({} tokens) without writing an answer",
                        turn.tokens
                    ));
                } else if silent && quiet && !last_prose.trim().is_empty() {
                    // …or it already said its piece before its last tool
                    // call, in a reply that shows no working: everything it
                    // said is on screen, and asked again it says it again
                    // (prod 11-14: the welcome guide's answer, four times).
                } else if silent {
                    // …or it ended its turn with nothing for the person to
                    // read. Asked once more, the way Claude Code does: the
                    // silent completion is dropped, not replayed, and the
                    // question takes its place. Silent again — or stopped
                    // by a refusal, which asking won't change — and the
                    // turn fails as the shared empty reply, never a ✓.
                    let why = turn.stop_reason.as_deref();
                    if !asked && silence_is_askable(why) {
                        tracing::info!(
                            "harness({}): no visible output after {executed_calls} tool call(s) (stop_reason {why:?}) — asking once more",
                            ctx.bot
                        );
                        asked = true;
                        messages.push(json!({ "role": "user", "content": NO_VISIBLE_OUTPUT }));
                        continue;
                    }
                    failed = Some(format!(
                        "{} — {} (stop_reason: {})",
                        mafold_transcript::failure::empty_reply(step_model.as_deref().unwrap_or("the model")),
                        if asked { "asked again after a silent stop, silent again" } else { "stopped with nothing to read" },
                        why.unwrap_or("not reported"),
                    ));
                }
                // …and someone spoke while it was answering, after its last
                // tool call: the answer is not the end of the reply. One more
                // round reads them at its boundary and goes on in this reply —
                // before, the turn ended here and they were answered in a
                // second bubble of their own (ops 12-09, flag `draftMove`).
                if !silent && failed.is_none() && !quiet && live.words_waiting().await {
                    messages.push(assistant_value(&turn));
                    continue;
                }
                // The answer, for a host that keeps the conversation.
                if keep.is_some() && !silent {
                    messages.push(assistant_value(&turn));
                }
                break;
            }
            messages.push(assistant_value(&turn));

            let mut at = 0;
            while let Some(call) = turn.calls.get(at) {
                if live.is_cancelled() { stopped = true; break 'rounds; }
                // Usually one call; a run of them when their plugin takes
                // them at the same time (`side_by_side`).
                let together = |c: &crate::runtime::ToolCall| {
                    unrunnable_call(c, turn.truncated).is_none()
                        && route.get(&c.name).is_some_and(|&i| Some(&i) == route.get(&call.name) && plugins[i].side_by_side(&c.name))
                };
                let batch = &turn.calls[at..][..turn.calls[at..].iter().take_while(|c| together(c)).count().max(1)];
                at += batch.len();
                executed_calls += batch.len() as u64;
                let refusal = unrunnable_call(call, turn.truncated);
                if let Some(why) = &refusal {
                    // On the card too: the user sees the call that did not
                    // run and why, not a phantom "edited 1 file".
                    tx.push(&AgentEvent::ToolCall {
                        id: call.id.clone(),
                        name: call.name.clone(),
                        input: json!({ "detail": if turn.truncated { "cut off by the output limit — not run" } else { "malformed arguments — not run" } }),
                    });
                    tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: why.clone() });
                    tx.push(&AgentEvent::ToolStatus { id: call.id.clone(), failed: true });
                }
                // The tool sent the room a message of the agent's own: the
                // reply moves below it.
                let mut went_out = false;
                let replies = match (refusal, route.get(&call.name)) {
                    (Some(why), _) => vec![why],
                    (None, Some(&idx)) => {
                        // Painted as the tool writes it — the call card the
                        // moment it opens, not when the tool returns — the
                        // way the daemon paints every tool event. A copy
                        // follows along, fed the same events in the same
                        // order, so it reads exactly as `tx` will.
                        let mut following = tx.untapped();
                        listening.store(true, Ordering::Relaxed);
                        let execution = plugins[idx].execute_all(&ctx, states[idx].as_mut(), &mut tx, batch);
                        tokio::pin!(execution);
                        let mut pulse = tokio::time::interval(PULSE_EVERY);
                        pulse.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                        let replies = loop {
                            tokio::select! {
                                biased;
                                _ = live.cancelled() => { stopped = true; break 'rounds; }
                                replies = &mut execution => break replies,
                                Some(ev) = hearing.recv() => {
                                    // At once when the transcript says so (a
                                    // call or its result), like the daemon's
                                    // push; anything else may wait for the
                                    // host's next tick.
                                    let sent_one = matches!(&ev, AgentEvent::Sent(t) if !t.trim().is_empty());
                                    let now = following.push(&ev) == Advance::Immediate;
                                    let d = catch_up(&mut sent, following.snapshot());
                                    if sent_one {
                                        yield Ok(Frame { steered: true, ..d.unwrap_or_default() });
                                    } else if let Some(d) = d {
                                        yield Ok(Frame { immediate: now, ..d });
                                    }
                                }
                                _ = pulse.tick() => yield Ok(Frame::append(String::new())),
                            }
                        };
                        // `tx` has all of it now, whatever the copy missed.
                        listening.store(false, Ordering::Relaxed);
                        while let Ok(ev) = hearing.try_recv() {
                            went_out |= matches!(&ev, AgentEvent::Sent(t) if !t.trim().is_empty());
                        }
                        replies
                    }
                    (None, None) => vec![format!("unknown tool: {}", call.name)],
                };
                // A tool result is text — except when it isn't. A plugin
                // that has to hand back something a model SEES (a picture)
                // wraps OpenAI content parts in `{"mafold_content": [...]}`
                // and they become the tool message's content verbatim.
                // Deliberately a shape, not a tool-name list: any plugin
                // may use it and the kernel still knows no tool names
                // (native-harness-v1 ruling 3). Anything else — including
                // a plugin that legitimately returns a JSON array, as the
                // memory search does — stays the string it already was.
                for (call, reply) in batch.iter().zip(replies) {
                    let content = serde_json::from_str::<Value>(&reply)
                        .ok()
                        .and_then(|v| v.get("mafold_content").cloned())
                        .filter(Value::is_array)
                        .unwrap_or(Value::String(reply));
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": call.id,
                        "content": content,
                    }));
                }
                // The step reaches the person as soon as it is done — into
                // the group still open on screen, which stays open across
                // rounds until the model says something. Sealing it here,
                // every round, is what put "Ran 1 tool" × 9 in a row where
                // the daemon shows one card.
                // Even with nothing new to draw: a tool can change what the host
                // shows around the reply (the line on its working card).
                let d = catch_up(&mut sent, tx.snapshot()).unwrap_or_default();
                yield Ok(Frame { immediate: true, steered: went_out, ..d });
            }

            // New tool results are new ground: a silence after them may be
            // asked about again.
            asked = false;

            if let Some(c) = compact.as_ref().filter(|c| read >= c.at_tokens) {
                let squeeze = squeeze(runtime.as_ref(), &mut messages, c, &mut words, &mut carried, step_model.clone());
                let done = tokio::select! {
                    biased;
                    _ = live.cancelled() => { stopped = true; break 'rounds; }
                    done = squeeze => done,
                };
                match done {
                    Ok(summary) => {
                        tx.push(&AgentEvent::Compacted { pre_tokens: Some(read), post_tokens: None, summary: Some(summary), flagged: Vec::new() });
                        if let Some(d) = catch_up(&mut sent, tx.snapshot()) { yield Ok(Frame { immediate: true, ..d }); }
                    }
                    // Not fatal here: the next step may still fit, and if
                    // it doesn't, the provider's refusal compacts again.
                    Err(why) => tracing::warn!("harness({}): compacting at {read} tokens failed: {why}", ctx.bot),
                }
            }
        }
        // A Stop can leave a tool mid-run; the closing acts below are not
        // the tool's to report.
        listening.store(false, Ordering::Relaxed);

        // Nothing said and nothing done: a turn that didn't answer. (The
        // plain path asks twice first; here the first round IS the answer.)
        // Handed back empty, the dispatcher discarded the draft and the
        // person who asked got no bubble at all.
        if !stopped && failed.is_none() && executed_calls == 0 && last_prose.trim().is_empty() && tx.content().trim().is_empty() {
            failed = Some(mafold_transcript::failure::empty_reply(step_model.as_deref().unwrap_or("the model")));
        }
        // Whatever happens next, the conversation as the model left it is
        // final here: the closing acts below write to the reply, not to it.
        if let Some(k) = keep.take() { k(std::mem::take(&mut messages)); }
        if let Some(e) = failed {
            // A provider failure mid-turn must not erase the transcript
            // of what already happened: seal it, fold it, and leave the
            // ONE failure note to the dispatcher — it names the cause and
            // what to do about it, and a second raw copy here was noise.
            if let Some(d) = catch_up(&mut sent, tx.finish_folded()) { yield Ok(d); }
            yield Err(e);
            return;
        }

        // What the tools used of the turn's own fuel is the turn's.
        for (p, state) in plugins.iter().zip(states.iter_mut()) {
            if let Some((used, ran)) = p.spent(state.as_mut()) {
                usage.plus(&used);
                stats.absorb(&ran);
            }
        }

        // Plugin closing acts (auto-deploy nets, platform-authored
        // confirmation lines) — before the Done stamp so their cards land
        // inside the run, and their LINES in the transcript ahead of the
        // stamp: the stamp is the last thing in a reply, and the fold
        // below must know about everything that precedes it.
        for (idx, p) in plugins.iter().enumerate() {
            // A stopped turn must not enter auto-deploy or other closing
            // side effects. Cancellation cannot undo a write already sent.
            if stopped || live.is_cancelled() { stopped = true; break; }
            let closing = p.finish(&ctx, states[idx].as_mut(), &mut tx, &last_prose);
            let line = tokio::select! {
                biased;
                _ = live.cancelled() => { stopped = true; break; }
                line = closing => line,
            };
            if let Some(line) = line {
                if !line.trim().is_empty() {
                    tx.seal();
                    tx.push_raw(&format!("\n\n{line}"));
                }
            }
        }

        stopped |= live.is_cancelled();
        if stopped {
            tx.seal();
            tx.push_raw(&stopped_line);
        } else if executed_calls > 0 || !last_prose.trim().is_empty() {
            stats.tool_calls = Some(executed_calls);
            tx.push(&AgentEvent::Stats(stats));
            tx.push(&AgentEvent::Done {
                duration_ms: Some(started.elapsed().as_secs_f64() * 1000.0),
                cost_usd: None,
                tokens: None, // the shared stats carry the full input + output total
            });
        } else { tx.seal(); }

        // The finished shape — the daemon's `finish_folded`: everything
        // up to the last tool group under one `{% mafold/trace %}` lid,
        // the answer and its stamp in the open, the markdown healed. A
        // REWRITE when it folds, because a fold is the one thing an append
        // cannot say; the plain tail when the transcript declines to fold
        // (one group, no narration) and the reply only grew.
        if let Some(d) = catch_up(&mut sent, tx.finish_folded()) { yield Ok(d); }
        let private = tx.take_private();
        if !private.is_empty() { yield Ok(Frame::private(private)); }
        if stopped { yield Ok(Frame::stopped()); }

        // Settle LAST: the reply is already in the user's hands, and a
        // ledger write must never be able to swallow it. Reaching here
        // means the turn produced a reply — a failed stream returned
        // above, unbilled. A STOPPED one is billed for the rounds it
        // completed: those tokens were spent.
        if let Some(bill) = bill {
            bill.settle.settle(&ctx, &bill.currency, usage).await;
        }
    };
    Box::pin(s)
}

/// The older part of `messages` summarized away ([`crate::compact`]):
/// the summary, or why it couldn't be. `words` follows the turn's words;
/// `carried` holds them once a compaction folded them away, so a second one
/// keeps them word for word too instead of leaving them to its notes.
async fn squeeze(
    runtime: &dyn ModelRuntime,
    messages: &mut Vec<Value>,
    c: &Compact,
    words: &mut Option<usize>,
    carried: &mut Option<Value>,
    model: Option<String>,
) -> Result<String, String> {
    let at = crate::compact::cut(messages, c.from).ok_or("nothing older to summarize")?;
    let summary = crate::compact::summarize(runtime, &messages[c.from..at], model).await?;
    if let Some(w) = words.filter(|w| (c.from..at).contains(w)) {
        *carried = Some(messages[w].clone());
    }
    *messages = crate::compact::rebuilt(std::mem::take(messages), c.from, at, &summary, carried.as_ref());
    *words = match *words {
        Some(w) if w >= at => Some(w + 1 + c.from - at),
        _ => None,
    };
    Ok(summary)
}

#[cfg(test)]
mod tap_tests {
    //! A host that draws the reply from the events (mafold-cli's daemon) hears
    //! every one the loop writes — a plugin's own cards included — and the
    //! text of a broken step taken back, exactly.

    use super::*;
    use crate::runtime::ToolCall;
    use std::sync::Mutex;

    /// Each step answers with the next script.
    struct Scripted(Mutex<Vec<Vec<ChatEvent>>>);

    #[async_trait]
    impl ModelRuntime for Scripted {
        fn label(&self) -> &'static str {
            "scripted"
        }
        fn step(&self, _: Vec<Value>, _: Option<Value>, _: bool, _: Option<String>) -> BoxStream<'static, ChatEvent> {
            Box::pin(futures::stream::iter(self.0.lock().unwrap().remove(0)))
        }
    }

    /// One tool, `lookup`, that draws its own card.
    struct Lookup;

    #[async_trait]
    impl HarnessPlugin for Lookup {
        fn id(&self) -> &'static str {
            "lookup"
        }
        async fn tools(&self, _: &TurnCtx) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "lookup".into(),
                description: "Look a word up.".into(),
                parameters: json!({ "type": "object", "properties": {} }),
                read_only: true,
            }]
        }
        async fn execute(
            &self,
            _: &TurnCtx,
            _: &mut (dyn std::any::Any + Send),
            tx: &mut Transcript,
            call: &ToolCall,
        ) -> String {
            tx.push(&AgentEvent::ToolCall { id: call.id.clone(), name: call.name.clone(), input: json!({}) });
            tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: "alpha means something".into() });
            "alpha means something".into()
        }
    }

    /// `lookup` again, but it opens its card and then works until it is told
    /// to finish.
    struct Slow(Arc<tokio::sync::Notify>);

    #[async_trait]
    impl HarnessPlugin for Slow {
        fn id(&self) -> &'static str {
            "slow"
        }
        async fn tools(&self, ctx: &TurnCtx) -> Vec<ToolSpec> {
            Lookup.tools(ctx).await
        }
        async fn execute(
            &self,
            _: &TurnCtx,
            _: &mut (dyn std::any::Any + Send),
            tx: &mut Transcript,
            call: &ToolCall,
        ) -> String {
            tx.push(&AgentEvent::ToolCall {
                id: call.id.clone(),
                name: call.name.clone(),
                input: json!({ "detail": "looking alpha up" }),
            });
            self.0.notified().await;
            tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: "alpha means something".into() });
            "alpha means something".into()
        }
    }

    fn done(content: &str, calls: Vec<ToolCall>) -> ChatEvent {
        ChatEvent::Done(TurnMsg { content: content.into(), calls, tokens: 3, ..Default::default() })
    }

    /// Runs `script` and hands back what the tap heard, in order, and the
    /// conversation the turn kept.
    async fn heard_and_kept(
        script: Vec<Vec<ChatEvent>>,
        plugins: Vec<Arc<dyn HarnessPlugin>>,
    ) -> (Vec<AgentEvent>, Vec<Value>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let kept = Arc::new(Mutex::new(None::<Vec<Value>>));
        let kept_into = kept.clone();
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let turn = Turn {
            ctx,
            runtime: Arc::new(Scripted(Mutex::new(script))),
            plugins,
            tools,
            messages: vec![json!({ "role": "user", "content": "hi" })],
            model: None,
            fallback: None,
            live: Arc::new(Unattended),
            stopped_line: String::new(),
            brain: false,
            bill: None,
            tap: Some(Arc::new(move |ev: &AgentEvent| sink.lock().unwrap().push(ev.clone()))),
            keep: Some(Box::new(move |m: Vec<Value>| *kept_into.lock().unwrap() = Some(m))),
            compact: None,
        };
        let frames: Vec<_> = run(turn).collect().await;
        assert!(frames.iter().all(Result::is_ok), "the turn failed: {frames:?}");
        let heard = events.lock().unwrap().clone();
        let kept = kept.lock().unwrap().take().expect("the turn hands its conversation back");
        (heard, kept)
    }

    async fn heard(script: Vec<Vec<ChatEvent>>, plugins: Vec<Arc<dyn HarnessPlugin>>) -> Vec<AgentEvent> {
        heard_and_kept(script, plugins).await.0
    }

    /// Someone spoke while the model was writing its answer, after its last
    /// tool call, and the host answers that in the same reply (flag
    /// `draftMove`, ops 12-09): the answer is not the end of the turn. One
    /// more round reads their words at its boundary, its answer goes on in the
    /// same reply, and the reply ends once. Before, the turn ended on the
    /// first answer and they got a second bubble of their own.
    #[tokio::test]
    async fn words_that_arrive_during_the_answer_get_one_more_round_in_the_same_reply() {
        /// Nothing at the first boundary; the words land while the first
        /// answer is being written, and the second boundary reads them.
        struct SpokeMeanwhile(Mutex<u32>);

        #[async_trait]
        impl Live for SpokeMeanwhile {
            fn is_cancelled(&self) -> bool {
                false
            }
            async fn cancelled(&self) {
                std::future::pending::<()>().await
            }
            async fn boundary(&self) -> Vec<(Option<String>, Value)> {
                let mut n = self.0.lock().unwrap();
                *n += 1;
                if *n == 2 {
                    vec![(Some("ops: no, the other file".into()), json!("no, the other file"))]
                } else {
                    Vec::new()
                }
            }
            async fn words_waiting(&self) -> bool {
                *self.0.lock().unwrap() == 1
            }
        }

        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let kept = Arc::new(Mutex::new(None::<Vec<Value>>));
        let kept_into = kept.clone();
        let plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(Lookup)];
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let script = vec![
            vec![ChatEvent::Text("The timeout is in config.ts.".into()), done("The timeout is in config.ts.", vec![])],
            vec![ChatEvent::Text("Then it is jobs.ts.".into()), done("Then it is jobs.ts.", vec![])],
        ];
        let turn = Turn {
            ctx,
            runtime: Arc::new(Scripted(Mutex::new(script))),
            plugins,
            tools,
            messages: vec![json!({ "role": "user", "content": "where is the timeout?" })],
            model: None,
            fallback: None,
            live: Arc::new(SpokeMeanwhile(Mutex::new(0))),
            stopped_line: String::new(),
            brain: false,
            bill: None,
            tap: Some(Arc::new(move |ev: &AgentEvent| sink.lock().unwrap().push(ev.clone()))),
            keep: Some(Box::new(move |m: Vec<Value>| *kept_into.lock().unwrap() = Some(m))),
            compact: None,
        };
        let frames: Vec<_> = run(turn).collect().await;
        assert!(frames.iter().all(Result::is_ok), "the turn failed: {frames:?}");
        assert!(frames.iter().flatten().any(|f| f.steered), "the seam's frame moves the reply below their words");

        let heard = events.lock().unwrap().clone();
        let at = |want: &dyn Fn(&AgentEvent) -> bool| heard.iter().position(|e| want(e));
        let first = at(&|e| matches!(e, AgentEvent::Text(t) if t.contains("config.ts"))).expect("the first answer");
        let seam = at(&|e| matches!(e, AgentEvent::Steered(s) if s.contains("the other file"))).expect("the seam");
        let second = at(&|e| matches!(e, AgentEvent::Text(t) if t.contains("jobs.ts"))).expect("the answer to them");
        assert!(first < seam && seam < second, "one reply, in the order it happened: {heard:?}");
        let ends = heard.iter().filter(|e| matches!(e, AgentEvent::Done { .. })).count();
        assert_eq!(ends, 1, "the reply ends once, after both answers");

        let kept = kept.lock().unwrap().take().expect("the conversation");
        let said: Vec<String> = kept.iter().map(|m| format!("{}: {}", m["role"].as_str().unwrap_or(""), m["content"])).collect();
        let pos = |needle: &str| said.iter().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle} in {said:?}"));
        assert!(pos("config.ts") < pos("no, the other file") && pos("no, the other file") < pos("jobs.ts"), "{said:?}");
    }

    /// `lookup`, in a reply that shows no working.
    struct QuietLookup;

    #[async_trait]
    impl HarnessPlugin for QuietLookup {
        fn id(&self) -> &'static str {
            "quiet-lookup"
        }
        async fn tools(&self, ctx: &TurnCtx) -> Vec<ToolSpec> {
            Lookup.tools(ctx).await
        }
        fn quiet(&self, _: &TurnCtx) -> bool {
            true
        }
        async fn execute(
            &self,
            ctx: &TurnCtx,
            state: &mut (dyn std::any::Any + Send),
            tx: &mut Transcript,
            call: &ToolCall,
        ) -> String {
            Lookup.execute(ctx, state, tx, call).await
        }
    }

    /// A quiet reply that said its piece before its last tool call ends
    /// there: asked again, it said it again (prod 11-14, the welcome guide,
    /// four times). One that shows its working is still asked once more.
    #[tokio::test]
    async fn a_quiet_reply_that_already_spoke_is_not_asked_to_speak_again() {
        let call = || ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let script = || vec![vec![done("Alpha means something.", vec![call()])], vec![done("", vec![])]];
        // Scripted panics if it is asked for a step it doesn't have.
        let (_, kept) = heard_and_kept(script(), vec![Arc::new(QuietLookup)]).await;
        assert_eq!(roles(&kept).last().map(String::as_str), Some("tool"), "{:?}", roles(&kept));
        let mut asked = script();
        asked.push(vec![done("Alpha means something.", vec![])]);
        let (_, kept) = heard_and_kept(asked, vec![Arc::new(Lookup)]).await;
        assert_eq!(roles(&kept).last().map(String::as_str), Some("assistant:Alpha means something."));
    }

    /// Who said what, in the kept conversation.
    fn roles(kept: &[Value]) -> Vec<String> {
        kept.iter()
            .map(|m| {
                let calls = m["tool_calls"].as_array().map_or(0, Vec::len);
                match m["role"].as_str().unwrap_or("?") {
                    "assistant" if calls > 0 => format!("assistant+{calls} call"),
                    "assistant" => format!("assistant:{}", m["content"].as_str().unwrap_or("")),
                    r => r.to_string(),
                }
            })
            .collect()
    }

    #[tokio::test]
    async fn a_plain_turn_keeps_the_answer_it_gave_not_the_broken_step() {
        let script = vec![vec![
            ChatEvent::Text("Hel".into()),
            ChatEvent::Restart,
            ChatEvent::Text("Hello there.".into()),
            done("Hello there.", vec![]),
        ]];
        let (_, kept) = heard_and_kept(script, vec![]).await;
        assert_eq!(roles(&kept), ["user", "assistant:Hello there."]);
    }

    #[tokio::test]
    async fn the_tool_loop_keeps_its_steps_their_results_and_the_answer() {
        let call = ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let script = vec![
            vec![ChatEvent::Text("Let me check.".into()), done("Let me check.", vec![call])],
            vec![ChatEvent::Text("Alpha means something.".into()), done("Alpha means something.", vec![])],
        ];
        let (_, kept) = heard_and_kept(script, vec![Arc::new(Lookup)]).await;
        assert_eq!(roles(&kept), ["user", "assistant+1 call", "tool", "assistant:Alpha means something."]);
        assert_eq!(kept[2]["tool_call_id"], "c1");
        assert_eq!(kept[2]["content"], "alpha means something");
    }

    fn texts(events: &[AgentEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Text(t) => Some(format!("text:{t}")),
                AgentEvent::TextRewind(t) => Some(format!("rewind:{t}")),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn a_broken_step_is_taken_back_exactly_on_the_plain_path() {
        let script = vec![vec![
            ChatEvent::Text("Hel".into()),
            ChatEvent::Text("lo th".into()),
            ChatEvent::Restart,
            ChatEvent::Text("Hello there.".into()),
            done("Hello there.", vec![]),
        ]];
        let events = heard(script, vec![]).await;
        assert_eq!(texts(&events), ["text:Hel", "text:lo th", "rewind:Hello th", "text:Hello there."]);
        assert!(matches!(events.last(), Some(AgentEvent::Done { .. })), "ends on Done: {events:?}");
    }

    /// A search the provider ran inside the step is drawn where it ran, on
    /// both paths, and the kernel keeps no call for it.
    #[tokio::test]
    async fn a_providers_own_search_is_drawn_in_place() {
        let ran = |id: &str| {
            vec![
                ChatEvent::Ran(AgentEvent::ToolCall { id: id.into(), name: "WebSearch".into(), input: json!({ "query": "q" }) }),
                ChatEvent::Ran(AgentEvent::ToolResult { id: id.into(), text: String::new() }),
            ]
        };
        let step = || {
            let mut step = ran("ws_1");
            step.extend([ChatEvent::Text("Found it.".into()), done("Found it.", vec![])]);
            step
        };
        for plugins in [vec![], vec![Arc::new(Lookup) as Arc<dyn HarnessPlugin>]] {
            let events = heard(vec![step()], plugins.clone()).await;
            let call_at = events.iter().position(|e| matches!(e, AgentEvent::ToolCall { id, .. } if id == "ws_1"));
            let result_at = events.iter().position(|e| matches!(e, AgentEvent::ToolResult { id, .. } if id == "ws_1"));
            let answer_at = events.iter().position(|e| matches!(e, AgentEvent::Text(t) if t == "Found it."));
            assert!(call_at.is_some() && call_at < result_at && result_at < answer_at, "{events:?}");
            let (_, kept) = heard_and_kept(vec![step()], plugins).await;
            assert_eq!(roles(&kept), ["user", "assistant:Found it."]);
        }
    }

    #[tokio::test]
    async fn the_tool_loop_tells_the_tap_its_plugins_cards_and_a_restart() {
        let call = ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let script = vec![
            vec![ChatEvent::Text("Let me ".into()), ChatEvent::Restart, ChatEvent::Text("Let me check.".into()), done("Let me check.", vec![call])],
            vec![ChatEvent::Text("Alpha means something.".into()), done("Alpha means something.", vec![])],
        ];
        let events = heard(script, vec![Arc::new(Lookup)]).await;
        assert_eq!(
            texts(&events),
            ["text:Let me ", "rewind:Let me ", "text:Let me check.", "text:Alpha means something."]
        );
        let call_at = events.iter().position(|e| matches!(e, AgentEvent::ToolCall { id, .. } if id == "c1"));
        let result_at = events.iter().position(|e| matches!(e, AgentEvent::ToolResult { id, .. } if id == "c1"));
        let answer_at = events.iter().position(|e| matches!(e, AgentEvent::Text(t) if t.starts_with("Alpha")));
        assert!(call_at < result_at && result_at < answer_at, "call, result, answer in order: {events:?}");
        assert!(matches!(events.last(), Some(AgentEvent::Done { .. })), "ends on Done: {events:?}");
    }

    /// The daemon draws the thinking block from the event, so it hears one
    /// per step — in front of the call that step made, and of the answer.
    #[tokio::test]
    async fn the_tap_hears_each_steps_thinking_in_front_of_what_it_did() {
        let call = ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let script = vec![
            vec![ChatEvent::Thinking("Look ".into()), ChatEvent::Thinking("it up.".into()), done("", vec![call])],
            vec![ChatEvent::Thinking("Found it.".into()), ChatEvent::Text("Alpha means something.".into()), done("Alpha means something.", vec![])],
        ];
        let events = heard(script, vec![Arc::new(Lookup)]).await;
        let order: Vec<String> = events
            .iter()
            .filter_map(|e| match e {
                AgentEvent::Thinking(t) => Some(format!("thinking:{t}")),
                AgentEvent::ToolCall { id, .. } => Some(format!("call:{id}")),
                AgentEvent::Text(t) => Some(format!("text:{t}")),
                _ => None,
            })
            .collect();
        assert_eq!(order, ["thinking:Look it up.", "call:c1", "thinking:Found it.", "text:Alpha means something."]);
    }

    /// A host that reads the frames (mafold-api's dispatcher) gets a running
    /// tool's card while the tool still runs, marked to be pushed at once —
    /// and its result the same way when it lands: the daemon's tool-by-tool
    /// painting. 11-03: the daemon's cards appeared tool by tool, @claude's
    /// didn't.
    #[tokio::test]
    async fn a_running_tools_card_goes_out_before_it_returns_and_at_once() {
        let call = ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let script = vec![
            vec![ChatEvent::Text("Let me check.".into()), done("Let me check.", vec![call])],
            vec![ChatEvent::Text("Alpha means something.".into()), done("Alpha means something.", vec![])],
        ];
        let finish = Arc::new(tokio::sync::Notify::new());
        let plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(Slow(finish.clone()))];
        let heard = Arc::new(Mutex::new(Vec::new()));
        let sink = heard.clone();
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let turn = Turn {
            ctx,
            runtime: Arc::new(Scripted(Mutex::new(script))),
            plugins,
            tools,
            messages: vec![json!({ "role": "user", "content": "hi" })],
            model: None,
            fallback: None,
            live: Arc::new(Unattended),
            stopped_line: String::new(),
            brain: false,
            bill: None,
            tap: Some(Arc::new(move |ev: &AgentEvent| sink.lock().unwrap().push(ev.clone()))),
            keep: None,
            compact: None,
        };
        let apply = |reply: &mut String, f: &Frame| {
            if f.rewrite { *reply = f.text.clone() } else { reply.push_str(&f.text) }
        };
        let mut frames = run(turn);
        let mut reply = String::new();
        // One deadline for the whole wait: the running tool's heartbeat sends
        // an empty frame every quarter second, so a deadline per frame would
        // never run out.
        let card = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            loop {
                let f = frames.next().await.expect("the turn is still going").expect("no failure");
                apply(&mut reply, &f);
                if reply.contains("looking alpha up") {
                    break f;
                }
            }
        })
        .await
        .expect("the card goes out while the tool runs");
        assert!(card.immediate, "the card is pushed at once, not behind the narration throttle");
        assert!(!reply.contains("alpha means something"), "the tool hasn't returned yet: {reply}");
        finish.notify_one();
        let mut landed = None;
        while let Some(f) = frames.next().await {
            let f = f.expect("no failure");
            apply(&mut reply, &f);
            if landed.is_none() && reply.contains("alpha means something") {
                landed = Some(f);
            }
        }
        assert!(landed.expect("the result lands").immediate, "the result is pushed at once too");
        assert!(reply.contains("Alpha means something."), "{reply}");
        // Following the running tool along didn't echo its events: the host's
        // tap heard each of them once.
        let heard = heard.lock().unwrap();
        let calls = heard.iter().filter(|e| matches!(e, AgentEvent::ToolCall { .. })).count();
        let results = heard.iter().filter(|e| matches!(e, AgentEvent::ToolResult { .. })).count();
        assert_eq!((calls, results), (1, 1), "{heard:?}");
    }

    /// A tool that sends the room a message of the agent's own says so
    /// ([`AgentEvent::Sent`]): one frame moves the reply below it, and in the
    /// brain card's shape the trail stays in the live box until the end folds
    /// it over the answer.
    #[tokio::test]
    async fn a_message_the_agent_sent_moves_its_reply_once_and_the_brain_box_folds() {
        struct Sends;
        #[async_trait]
        impl HarnessPlugin for Sends {
            fn id(&self) -> &'static str {
                "sends"
            }
            async fn tools(&self, _: &TurnCtx) -> Vec<ToolSpec> {
                vec![ToolSpec { name: "send".into(), description: String::new(), parameters: json!({ "type": "object" }), read_only: false }]
            }
            async fn execute(&self, _: &TurnCtx, _: &mut (dyn std::any::Any + Send), tx: &mut Transcript, call: &ToolCall) -> String {
                tx.push(&AgentEvent::ToolCall { id: call.id.clone(), name: "send".into(), input: json!({}) });
                if call.id == "slow" {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                tx.push(&AgentEvent::ToolResult { id: call.id.clone(), text: "sent".into() });
                tx.push(&AgentEvent::Sent("found it".into()));
                if call.id == "slow" {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                "sent".into()
            }
        }
        // Heard while the tool still runs, or only once it has returned.
        for id in ["slow", "quick"] {
            let call = ToolCall { id: id.into(), name: "send".into(), arguments: "{}".into(), ..Default::default() };
            let script = vec![
                vec![ChatEvent::Text("Looking.".into()), done("Looking.", vec![call])],
                vec![ChatEvent::Text("Fixed.".into()), done("Fixed.", vec![])],
            ];
            let plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(Sends)];
            let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
            let tools = Tools::of(&plugins, &ctx, "probe").await;
            let turn = Turn {
                ctx,
                runtime: Arc::new(Scripted(Mutex::new(script))),
                plugins,
                tools,
                messages: vec![json!({ "role": "user", "content": "hi" })],
                model: None,
                fallback: None,
                live: Arc::new(Unattended),
                stopped_line: String::new(),
                brain: true,
                bill: None,
                tap: None,
                keep: None,
                compact: None,
            };
            let mut reply = String::new();
            let mut moves = Vec::new();
            for f in run(turn).collect::<Vec<_>>().await {
                let f = f.expect("no failure");
                if f.rewrite { reply = f.text.clone() } else { reply.push_str(&f.text) }
                if f.steered {
                    moves.push(reply.clone());
                }
            }
            assert_eq!(moves.len(), 1, "{id}: the reply moves once: {moves:?}");
            assert!(moves[0].contains("{% mafold/brain live=true %}") && moves[0].contains("found it"), "{id}: {}", moves[0]);
            assert!(reply.starts_with("{% mafold/brain summary="), "{id}: {reply}");
            let answer = reply.split("{% /mafold/brain %}").nth(1).expect("folded");
            assert!(answer.contains("Fixed."), "{id}: {reply}");
        }
    }

    /// The host's settle, kept for a look.
    struct Kept(Arc<Mutex<Option<TokenUsage>>>);

    #[async_trait]
    impl Settle for Kept {
        async fn settle(&self, _: &TurnCtx, _: &str, usage: TokenUsage) {
            *self.0.lock().unwrap() = Some(usage);
        }
    }

    /// A step that read `read` tokens from the prompt cache and wrote `write`.
    fn cached(content: &str, calls: Vec<ToolCall>, input: u64, read: u64, write: u64) -> ChatEvent {
        let stats = RunStats { cache_read_tokens: Some(read), cache_write_tokens: Some(write), ..Default::default() };
        ChatEvent::Done(TurnMsg { content: content.into(), calls, tokens: 3, input_tokens: input, stats, ..Default::default() })
    }

    async fn settled(script: Vec<Vec<ChatEvent>>, plugins: Vec<Arc<dyn HarnessPlugin>>) -> TokenUsage {
        let got = Arc::new(Mutex::new(None));
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let turn = Turn {
            ctx,
            runtime: Arc::new(Scripted(Mutex::new(script))),
            plugins,
            tools,
            messages: vec![json!({ "role": "user", "content": "hi" })],
            model: None,
            fallback: None,
            live: Arc::new(Unattended),
            stopped_line: String::new(),
            brain: false,
            bill: Some(Bill { currency: "claude-opus-5-5".into(), settle: Arc::new(Kept(got.clone())), prompt_chars: 4_000 }),
            tap: None,
            keep: None,
            compact: None,
        };
        let frames: Vec<_> = run(turn).collect().await;
        assert!(frames.iter().all(Result::is_ok), "the turn failed: {frames:?}");
        let usage = got.lock().unwrap().take();
        usage.expect("the turn settles")
    }

    /// A turn bills the prompt cache it read and wrote, every round of it, on
    /// either path. @claude re-reads its whole conversation from the cache on
    /// every call, and until 12-02 none of it reached the bill.
    #[tokio::test]
    async fn a_turn_settles_its_cache_reads_and_writes() {
        let call = ToolCall { id: "c1".into(), name: "lookup".into(), arguments: "{}".into(), ..Default::default() };
        let looped = settled(
            vec![vec![cached("", vec![call], 2, 1_000, 300)], vec![cached("Alpha.", vec![], 4, 1_300, 50)]],
            vec![Arc::new(Lookup)],
        )
        .await;
        assert_eq!(looped, TokenUsage { input_tokens: 6, output_tokens: 6, cache_read_tokens: 2_300, cache_write_tokens: 350 });
        let plain = settled(vec![vec![cached("Alpha.", vec![], 4, 1_300, 50)]], vec![]).await;
        assert_eq!(plain, TokenUsage { input_tokens: 4, output_tokens: 3, cache_read_tokens: 1_300, cache_write_tokens: 50 });
        // A provider that said nothing is estimated from the prompt; one that
        // said only what it read from the cache is not.
        let said = |stats: RunStats| {
            vec![vec![ChatEvent::Text("Alpha.".into()), ChatEvent::Done(TurnMsg { content: "Alpha.".into(), stats, ..Default::default() })]]
        };
        let silent = settled(said(RunStats::default()), vec![]).await;
        assert_eq!(silent, TokenUsage { input_tokens: 1_000, output_tokens: 1, ..Default::default() });
        let cache_only = settled(said(RunStats { cache_read_tokens: Some(900), ..Default::default() }), vec![]).await;
        assert_eq!(cache_only, TokenUsage { cache_read_tokens: 900, ..Default::default() });
    }
}

#[cfg(test)]
mod compact_tests {
    //! The loop compacts its own conversation: past the host's mark, and
    //! when a provider refuses a step as too long — and goes on.

    use super::*;
    use crate::runtime::ToolCall;
    use std::sync::Mutex;

    /// Each step answers with the next script, and every request is kept.
    struct Recorded {
        script: Mutex<Vec<Vec<ChatEvent>>>,
        asked: Arc<Mutex<Vec<Vec<Value>>>>,
    }

    #[async_trait]
    impl ModelRuntime for Recorded {
        fn label(&self) -> &'static str {
            "recorded"
        }
        fn step(&self, messages: Vec<Value>, _: Option<Value>, _: bool, _: Option<String>) -> BoxStream<'static, ChatEvent> {
            self.asked.lock().unwrap().push(messages);
            Box::pin(futures::stream::iter(self.script.lock().unwrap().remove(0)))
        }
    }

    struct Echo;

    #[async_trait]
    impl HarnessPlugin for Echo {
        fn id(&self) -> &'static str {
            "echo"
        }
        async fn tools(&self, _: &TurnCtx) -> Vec<ToolSpec> {
            vec![ToolSpec { name: "echo".into(), description: "Echo.".into(), parameters: json!({ "type": "object" }), read_only: true }]
        }
        async fn execute(&self, _: &TurnCtx, _: &mut (dyn std::any::Any + Send), _: &mut Transcript, _: &ToolCall) -> String {
            "echoed".into()
        }
    }

    fn calls(i: usize, read: u64) -> Vec<ChatEvent> {
        let call = ToolCall { id: format!("c{i}"), name: "echo".into(), arguments: "{}".into(), ..Default::default() };
        vec![ChatEvent::Done(TurnMsg { calls: vec![call], input_tokens: read, tokens: 1, ..Default::default() })]
    }

    fn says(t: &str) -> Vec<ChatEvent> {
        vec![ChatEvent::Done(TurnMsg { content: t.into(), tokens: 1, ..Default::default() })]
    }

    /// Runs the turn: the requests the model got, what the tap heard, and
    /// whether the turn failed.
    async fn run_with(script: Vec<Vec<ChatEvent>>, at_tokens: u64) -> (Vec<Vec<Value>>, Vec<AgentEvent>, bool) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let plugins: Vec<Arc<dyn HarnessPlugin>> = vec![Arc::new(Echo)];
        let ctx = TurnCtx { bot: "probe".into(), ..Default::default() };
        let tools = Tools::of(&plugins, &ctx, "probe").await;
        let turn = Turn {
            ctx,
            runtime: Arc::new(Recorded { script: Mutex::new(script), asked: asked.clone() }),
            plugins,
            tools,
            messages: vec![json!({ "role": "system", "content": "sys" }), json!({ "role": "user", "content": "build it" })],
            model: None,
            fallback: None,
            live: Arc::new(Unattended),
            stopped_line: String::new(),
            brain: false,
            bill: None,
            tap: Some(Arc::new(move |ev: &AgentEvent| sink.lock().unwrap().push(ev.clone()))),
            keep: None,
            compact: Some(Compact { from: 1, at_tokens }),
        };
        let frames: Vec<_> = run(turn).collect().await;
        let failed = frames.iter().any(Result::is_err);
        let asked = asked.lock().unwrap().clone();
        let heard = events.lock().unwrap().clone();
        (asked, heard, failed)
    }

    fn summary_in(request: &[Value]) -> bool {
        request.iter().any(|m| m["content"].as_str().is_some_and(|c| c.starts_with(crate::compact::SUMMARY_HEAD)))
    }

    #[tokio::test]
    async fn past_the_mark_the_older_rounds_become_a_summary() {
        let mut script: Vec<Vec<ChatEvent>> = (0..4).map(|i| calls(i, 10)).collect();
        script.push(calls(4, 500)); // this step read past the mark…
        script.push(says("notes: echoed four times")); // …so the summary is asked for
        script.push(says("Done."));
        let (asked, heard, failed) = run_with(script, 400).await;
        assert!(!failed);
        let summary_request = &asked[5];
        assert!(summary_request[1]["content"].as_str().unwrap().contains("<conversation>"), "the summarizer reads the old part");
        let next = &asked[6];
        assert!(summary_in(next), "the step after reads the summary: {next:?}");
        let note = next[1]["content"].as_str().unwrap();
        assert!(note.contains("notes: echoed four times") && note.ends_with("build it"), "the turn's words survive: {note}");
        assert!(next.len() < asked[4].len(), "shorter than before");
        assert!(heard.iter().any(|e| matches!(e, AgentEvent::Compacted { pre_tokens: Some(500), .. })));
    }

    /// devapi 12-19: the second compaction of one turn summarized the first
    /// summary — clipped, with the turn's words at its end — and the agent
    /// went looking for what it had been asked.
    #[tokio::test]
    async fn a_second_compaction_keeps_the_words_and_reads_the_first_notes_whole() {
        let mut script: Vec<Vec<ChatEvent>> = (0..4).map(|i| calls(i, 10)).collect();
        script.push(calls(4, 500));
        script.push(says(&format!("notes one {}", "x".repeat(3_000))));
        script.extend((5..8).map(|i| calls(i, 10)));
        script.push(calls(8, 500));
        script.push(says("notes two"));
        script.push(says("Done."));
        let (asked, heard, failed) = run_with(script, 400).await;
        assert!(!failed);
        let second_summary = asked[10][1]["content"].as_str().unwrap();
        assert!(second_summary.contains(&"x".repeat(3_000)) && second_summary.contains("build it"), "the first notes, whole");
        let note = asked[11][1]["content"].as_str().unwrap();
        assert!(note.contains("notes two") && !note.contains("notes one"), "{note}");
        assert!(note.ends_with("build it"), "the turn's words survive a second compaction: {note}");
        assert_eq!(heard.iter().filter(|e| matches!(e, AgentEvent::Compacted { .. })).count(), 2);
    }

    #[tokio::test]
    async fn a_step_refused_as_too_long_is_compacted_and_asked_again() {
        let mut script: Vec<Vec<ChatEvent>> = (0..4).map(|i| calls(i, 10)).collect();
        script.push(vec![ChatEvent::Failed("400: prompt is too long: 210000 tokens > 200000 maximum".into())]);
        script.push(says("notes"));
        script.push(says("Done."));
        let (asked, _, failed) = run_with(script, u64::MAX).await;
        assert!(!failed, "the turn went on");
        assert_eq!(asked.len(), 7);
        assert!(summary_in(&asked[6]));
    }

    #[tokio::test]
    async fn refused_again_after_compacting_the_turn_fails() {
        let mut script: Vec<Vec<ChatEvent>> = (0..4).map(|i| calls(i, 10)).collect();
        script.push(vec![ChatEvent::Failed("context_length_exceeded".into())]);
        script.push(says("notes"));
        script.push(vec![ChatEvent::Failed("context_length_exceeded".into())]);
        let (asked, _, failed) = run_with(script, u64::MAX).await;
        assert!(failed);
        assert_eq!(asked.len(), 7, "asked once again, not forever");
    }
}
