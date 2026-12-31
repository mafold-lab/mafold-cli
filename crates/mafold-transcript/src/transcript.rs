//! The transcript state machine: a stream of [`AgentEvent`]s in, the reply's
//! evolving markdoc out.
//!
//! This is the part of "what an agent turn looks like in chat" that is NOT the
//! card formatting ([`crate::render`]) and NOT the transport: how narration and
//! tool activity interleave, which consecutive tool cards collapse into one
//! `{% mafold/run %}` group, and how a tool's RESULT finds its way back into
//! the card of the call that produced it.
//!
//! Two transports read it, and they read it differently — which is why the
//! state machine is shared and the reading is not:
//!
//!   * the self-hosted daemon pushes whole snapshots (`editDraft`, the Telegram
//!     draft model) because its harness streams every call first and every
//!     result after, out of order — a card must be able to change after it was
//!     painted. It reads [`Transcript::snapshot`].
//!   * a brain inside the api yields append-only deltas, because it executes
//!     its own tools synchronously and a group is already complete by the time
//!     it closes. It reads [`Transcript::take_committed`].
//!
//! Neither is a special case of the other, and neither gets its own renderer.

use std::collections::{HashMap, HashSet};

use crate::event::AgentEvent;
use crate::prose;
use crate::render::{self, GroupItem, ToolStep};

/// Narration is committed in batches this large so a snapshot isn't rewritten
/// per token. Matches the daemon's long-standing value.
const TEXT_BATCH: usize = 240;

/// What the caller should do about the event it just fed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advance {
    /// Nothing about the CONTENT changed — a heartbeat, a session id, an image
    /// the caller uploads out-of-band. The caller may still want to push (to
    /// refresh a liveness indicator); the transcript has no opinion.
    Quiet,
    /// Content grew. A throttled push is enough: narration reads fine arriving
    /// in ~300ms batches.
    Streamed,
    /// Paint NOW, throttle bypassed. A tool call or its result is the "middle
    /// state" the transcript model promises — batching it behind a timer is
    /// exactly what makes a working agent look like it went quiet.
    Immediate,
    /// Terminal. Nothing more will come; [`Transcript::finish`] has the final
    /// content, and it no longer carries a generating indicator.
    Done,
}

/// How many bytes of pending narration are safe to commit right now. A
/// producer whose text may contain card tags uses this to avoid committing
/// half of one (the daemon's `cardtags::commit_boundary`).
pub type Boundary = fn(&str) -> usize;

/// Canonicalise committed content. The daemon splices the official namespace
/// into bare card tags here (`{% html %}` → `{% mafold/html %}`).
pub type Qualify = fn(&str) -> String;

/// Who else hears every event a transcript is fed ([`Transcript::set_tap`]):
/// a driver that renders the reply itself, from the events, rather than from
/// this transcript's snapshots — mafold-cli running the Mafold Harness loop,
/// whose daemon draws every runtime's reply from the same event stream.
pub type Tap = std::sync::Arc<dyn Fn(&AgentEvent) + Send + Sync>;

/// End-of-turn stamps the DRIVER appends after the reply is written. They are
/// not an answer, so a tail holding nothing else is an empty message.
const DRIVER_CARDS: [&str; 2] = ["mafold/result", "mafold/bgtasks"];

/// Does `md` open any card that isn't one of [`DRIVER_CARDS`]? Used to tell a
/// reply that answered in cards from one that merely got stamped.
fn has_own_card(md: &str) -> bool {
    let mut rest = md;
    while let Some(i) = rest.find("{%") {
        let after = &rest[i + 2..];
        let Some(close) = after.find("%}") else { return false };
        let inner = after[..close].trim();
        rest = &after[close + 2..];
        if inner.starts_with('/') {
            continue; // a close tag names a card already counted at its open
        }
        let name = inner.split_whitespace().next().unwrap_or("");
        if name.is_empty() {
            continue;
        }
        if DRIVER_CARDS.contains(&name) || render::NOTICE_CARDS.contains(&name) {
            // What a stamp or a notice HOLDS is the stamp's too: the compaction
            // card wraps its summary in `{% mafold/only %}`, and that inner tag
            // is not the model answering in cards.
            if !inner.ends_with('/') {
                if let Some(end) = rest.find(&format!("{{% /{name} %}}")) {
                    rest = &rest[end..];
                }
            }
            continue;
        }
        return true;
    }
    false
}

/// The finished reply with a memory save made AFTER the answer moved to just
/// before it; `None` when there is none to move.
///
/// Both folds take what follows the last tool group for the answer. An agent
/// that answers in full, saves a note and signs off ("see above") had its
/// answer shut in the fold and the sign-off left alone on show (ops 12-28, his
/// DM with @opsdu:du). Keeping a note is not work the reply is about, so where
/// it happened doesn't say what the answer is.
///
/// Saving FIRST reads the same way round ("I'll note that." → save → the
/// answer), so length decides: only when what was said before the save is
/// longer than what came after it is it the answer. Then both stay in the
/// open, in the order they were said.
fn answer_after_memory(full: &str) -> Option<String> {
    const OPEN: &str = "\n{% mafold/run ";
    const CLOSE: &str = "{% /mafold/run %}";
    let last = full.rfind(CLOSE)? + CLOSE.len();
    let (mut saves, mut said) = (String::new(), String::new());
    // Back over every group at the end that only kept memory: `end` is where
    // the group in hand closes, then where the work before them all does.
    let mut end = last;
    while end > 0 {
        let start = full[..end].rfind(OPEN)?;
        let body = &full[start + OPEN.len()..end - CLOSE.len()];
        if !render::only_memory(body.split_once("%}").map_or("", |(_, b)| b)) {
            break;
        }
        let before = full[..start].rfind(CLOSE).map_or(0, |k| k + CLOSE.len());
        saves.insert_str(0, &full[start..end]);
        said.insert_str(0, &full[before..start]);
        end = before;
    }
    // A notice line among it (a steer, a limit) is tied to its place in time.
    if saves.is_empty() || said.lines().any(render::is_notice_line) {
        return None;
    }
    let tail = &full[last..];
    let after = &tail[..stamps_at(tail)];
    let size = |s: &str| s.trim().chars().count();
    let answered = !render::strip_cards(&said).trim().is_empty() || has_own_card(&said);
    if !answered || size(&said) <= size(after) {
        return None;
    }
    Some(format!("{}{saves}\n\n{}\n\n{}", &full[..end], said.trim(), tail.trim_start()))
}

/// A running reply in the live brain card ([`Transcript::set_brain`]). All of
/// it goes in the box but an ask nobody has answered: the turn is parked on
/// that card, and a question at the bottom of a box that scrolls is one nobody
/// sees — it stays under the box, where it can be tapped.
fn boxed(live: &str) -> String {
    let (trail, ask) = live.split_at(open_ask_at(live).unwrap_or(live.len()));
    let mut out = if trail.trim().is_empty() { String::new() } else { render::brain_card(trail) };
    out.push_str(ask);
    out
}

/// Where the `{% mafold/ask %}` a turn is parked on starts: the last one,
/// unanswered, with nothing after it.
fn open_ask_at(md: &str) -> Option<usize> {
    const OPEN: &str = "{% mafold/ask";
    const CLOSE: &str = "{% /mafold/ask %}";
    let at = md.rfind(OPEN)?;
    let opener_end = at + md[at..].find("%}")? + 2;
    if md[at..opener_end].contains("answered=") {
        return None;
    }
    let rest = &md[opener_end..];
    let close = rest.find(CLOSE)?;
    rest[close + CLOSE.len()..].trim().is_empty().then_some(at)
}

/// Where the driver's end-of-turn stamps ([`DRIVER_CARDS`]) begin in `tail`,
/// the part of a reply after its last tool group — else its end. Read off
/// the END, card by card: the stamps are what the driver appended last, and
/// an answer that merely names one of them is still the answer.
fn stamps_at(tail: &str) -> usize {
    let mut at = tail.len();
    'peel: loop {
        let head = tail[..at].trim_end();
        for name in DRIVER_CARDS {
            let opener = format!("{{% {name}");
            let Some(start) = head.rfind(&opener) else { continue };
            let card = &head[start..];
            let whole = card.ends_with(&format!("{{% /{name} %}}"))
                || (card.ends_with("/%}") && card.matches("%}").count() == 1);
            if whole {
                at = start;
                continue 'peel;
            }
        }
        return at;
    }
}

fn commit_everything(buf: &str) -> usize {
    buf.len()
}

fn verbatim(full: &str) -> String {
    full.to_string()
}

/// `Clone` so a driver can keep the reply as it stood and put it back: a
/// hosted step whose stream broke is asked again from the top, and what it
/// had said is taken back first (mafold-api's `ChatEvent::Restart`).
#[derive(Clone)]
pub struct Transcript {
    stats: Option<crate::RunStats>,
    stats_started: std::time::Instant,
    first_text_ms: Option<u64>,
    stat_calls: HashSet<String>,
    stat_outcomes: HashMap<String, bool>,
    compactions: u64,
    /// Content committed to the reply so far.
    full: String,
    /// Narration the model has produced but that isn't committed yet.
    buf: String,
    /// Lines of our own ([`Transcript::insert_raw`]: a steer seam, a notice,
    /// a usage limit) that arrived while the reply ended inside an open card
    /// or fence. Put there, a line is part of the card's body; it goes in right
    /// after the block closes instead ([`Transcript::commit`]).
    held: String,
    /// The pending consecutive tool cards → one `{% mafold/run %}`. Held as
    /// SLOTS, not as appended text: a call takes its slot immediately (so it
    /// paints right away) and holds it for its result, which is what lets the
    /// group read `call → its output` even when every call streams before
    /// every result.
    group: Vec<GroupItem>,
    /// tool_use_id → slot index in `group`.
    open: HashMap<String, usize>,
    /// Per-category tool counts driving the group's human summary.
    counts: HashMap<&'static str, usize>,
    /// tool_use_id → lowercased tool name, for the renderer.
    names: HashMap<String, String>,
    /// Cursor into `full` for [`Transcript::take_committed`].
    emitted: usize,
    boundary: Boundary,
    qualify: Qualify,
    /// Per-category tool counts for the WHOLE turn — `counts` is cleared every
    /// time a group closes, and the fold's one-line summary has to describe all
    /// of them.
    totals: HashMap<&'static str, usize>,
    /// Tool steps committed this turn, across every group. The fold's step
    /// count.
    steps: usize,
    /// Groups closed this turn. Below two (and with no interim narration) there
    /// is nothing a fold would hide — see [`Transcript::finish_folded`].
    groups: usize,
    /// The counts and step total of the group that closed LAST. `finish_folded`
    /// can leave that one group outside the lid; when it does, the lid's own
    /// summary has to stop counting it, and the whole-turn `totals` can't say
    /// which share to drop.
    last_group: (HashMap<&'static str, usize>, usize),
    /// Parts of cards this turn rendered that only some readers may read —
    /// state for whoever posts the reply to write ([`Transcript::take_private`]).
    private: Vec<crate::render::PrivateItem>,
    /// No working shown ([`Transcript::quiet`]): tool steps draw nothing and
    /// the turn ends without its stamp.
    quiet: bool,
    /// A quiet tool step stood between the narration so far and whatever is
    /// said next — which then starts a paragraph of its own, the way it would
    /// have below the step's card.
    quiet_break: bool,
    /// See [`Tap`]. Kept by a clone, so a transcript put back after a broken
    /// step goes on telling the same listener.
    tap: Option<Tap>,
    /// The brain card's shapes ([`Transcript::set_brain`]).
    brain: bool,
}

impl Default for Transcript {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod stats_tests {
    use super::*;
    use crate::RunStats;
    use serde_json::{json, Value};

    fn details(tx: &mut Transcript) -> Value {
        tx.push(&AgentEvent::Done { duration_ms: Some(1234.0), cost_usd: None, tokens: None });
        let md = tx.snapshot();
        let result = &md[md.rfind("{% mafold/result").unwrap()..];
        let body = result.split_once("%}").unwrap().1.split("{% /mafold/result %}").next().unwrap();
        serde_json::from_str(body).unwrap()
    }
    #[test]
    fn stats_are_quiet_and_the_result_keeps_exact_numbers_and_known_failures() {
        let mut tx = Transcript::new();
        let stats = RunStats { run_id: Some("run-1".into()), total_tokens: Some(12345), ..Default::default() };
        assert_eq!(tx.push(&AgentEvent::Stats(stats.clone())), Advance::Quiet);
        tx.push(&AgentEvent::ToolCall { id: "t1".into(), name: "bash".into(), input: json!({"command":"false"}) });
        let before = tx.snapshot();
        tx.push(&AgentEvent::Stats(stats));
        assert_eq!(tx.snapshot(), before);
        tx.push(&AgentEvent::ToolStatus { id: "t1".into(), failed: true });
        let data = details(&mut tx);
        assert_eq!(data["total_tokens"], 12345);
        assert_eq!(data["duration_ms"], 1234.0);
        assert_eq!(data["tool_calls"], 1);
        assert_eq!(data["tool_errors"], 1);
        assert!(data["input_tokens"].is_null());
        assert!(data["captured_at_ms"].as_u64().unwrap() > 0);
    }
    /// A wallet reply's card carries what the ledger charged, per currency,
    /// and no dollar figure of the runtime's own — not one it streamed, not
    /// one it reported at Done (PR 4c, 10-31).
    #[test]
    fn a_wallet_reply_carries_the_ledgers_charge_and_no_runtime_price() {
        use crate::WalletCharge;
        let mut tx = Transcript::new();
        tx.push(&AgentEvent::Stats(RunStats {
            cost_usd: Some(0.42),
            cost_kind: Some("estimated".into()),
            total_tokens: Some(9000),
            ..Default::default()
        }));
        tx.push(&AgentEvent::Stats(RunStats {
            wallet: Some(vec![
                WalletCharge { currency: "deepseek-v4-flash".into(), charged: 1234 },
                WalletCharge { currency: "deepseek-v4-pro".into(), charged: 56 },
            ]),
            wallet_partial: Some(true),
            ..Default::default()
        }));
        tx.push(&AgentEvent::Done { duration_ms: Some(1000.0), cost_usd: Some(0.5), tokens: None });
        let md = tx.snapshot();
        let result = &md[md.rfind("{% mafold/result").unwrap()..];
        let (tag, rest) = result.split_once("%}").unwrap();
        assert!(!tag.contains("cost="), "no dollar attribute: {tag}");
        let data: Value = serde_json::from_str(rest.split("{% /mafold/result %}").next().unwrap()).unwrap();
        assert_eq!(
            data["wallet"],
            json!([{"currency":"deepseek-v4-flash","charged":1234},{"currency":"deepseek-v4-pro","charged":56}])
        );
        assert_eq!(data["wallet_partial"], true);
        assert!(data["cost_usd"].is_null() && data["cost_kind"].is_null(), "{data}");
        assert_eq!(data["total_tokens"], 9000, "the rest of the stats are untouched");
    }

    /// Every other turn's body reads exactly as before: no wallet keys at all.
    #[test]
    fn a_turn_off_the_wallet_has_no_wallet_keys() {
        let mut tx = Transcript::new();
        tx.push(&AgentEvent::Stats(RunStats { cost_usd: Some(0.42), ..Default::default() }));
        let data = details(&mut tx);
        assert!(data.get("wallet").is_none() && data.get("wallet_partial").is_none(), "{data}");
        assert_eq!(data["cost_usd"], 0.42);
    }

    #[test]
    fn unknown_tool_outcome_does_not_claim_zero_failures() {
        let mut tx = Transcript::new();
        tx.push(&AgentEvent::Stats(RunStats::default()));
        tx.push(&AgentEvent::ToolCall { id: "t1".into(), name: "tool".into(), input: json!({}) });
        tx.push(&AgentEvent::ToolResult { id: "t1".into(), text: "error is just text".into() });
        assert!(details(&mut tx)["tool_errors"].is_null());
    }
}

impl Transcript {
    /// A transcript whose text is committed verbatim — right for any producer
    /// that doesn't emit card tags in its narration.
    pub fn new() -> Self {
        Self::with_text_policy(commit_everything, verbatim)
    }

    /// A transcript that holds back a chunk ending mid-tag and canonicalises
    /// committed content. Both hooks are plain functions rather than a trait
    /// object: the only implementation that needs them is the daemon's, and it
    /// already has them as free functions.
    pub fn with_text_policy(boundary: Boundary, qualify: Qualify) -> Self {
        Self {
            stats: None,
            stats_started: std::time::Instant::now(),
            first_text_ms: None,
            stat_calls: HashSet::new(),
            stat_outcomes: HashMap::new(),
            compactions: 0,
            full: String::new(),
            buf: String::new(),
            held: String::new(),
            group: Vec::new(),
            open: HashMap::new(),
            counts: HashMap::new(),
            names: HashMap::new(),
            emitted: 0,
            boundary,
            qualify,
            totals: HashMap::new(),
            steps: 0,
            groups: 0,
            last_group: (HashMap::new(), 0),
            private: Vec::new(),
            quiet: false,
            quiet_break: false,
            tap: None,
            brain: false,
        }
    }

    /// Read this reply as the brain card does (flag `brainCard`,
    /// `mafold_types::brain`): [`Transcript::snapshot`] boxes the whole trail
    /// in one live `{% mafold/brain %}`, and [`Transcript::finish_folded`]
    /// folds it in place, over the answer. The events and what is committed
    /// don't change, only the two shapes read off them.
    pub fn set_brain(&mut self, on: bool) {
        self.brain = on;
    }

    /// Hand every event this transcript is fed — and what [`push_raw`]
    /// splices in, as text — to `tap` as well, before it is applied here.
    ///
    /// [`push_raw`]: Transcript::push_raw
    pub fn set_tap(&mut self, tap: Tap) {
        self.tap = Some(tap);
    }

    /// The same reply, with nobody listening: a copy to follow along with
    /// while the original is busy being written to elsewhere, fed the same
    /// events — and since a plain `clone` keeps the tap, without telling
    /// the tap about each of them a second time.
    pub fn untapped(&self) -> Transcript {
        let mut copy = self.clone();
        copy.tap = None;
        copy
    }

    /// A reply that shows none of its working: no tool cards, no
    /// `{% mafold/result %}` stamp at the end — only what was said, and the
    /// cards the model wrote. For a voice that has to read as a person
    /// talking, not a machine running (the onboarding stage's clerk: a
    /// newcomer's first sight was «Ran 1 tool» and «2.3 s · 23.4K tok», owner
    /// 2026-11-07). The stats are still kept; nothing draws them.
    pub fn quiet(mut self) -> Self {
        self.quiet = true;
        self
    }

    /// Commit as much pending narration as the text policy allows. Called on
    /// every batch boundary and by the caller's idle tick, so narration keeps
    /// moving during a long silent stretch.
    pub fn flush_text(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        let n = (self.boundary)(&self.buf);
        if n == 0 {
            return;
        }
        let tagged = self.buf[..n].contains("{%");
        self.commit(n);
        // Only re-canonicalise when a tag actually landed: `qualify` walks the
        // whole message, and most commits are plain prose.
        if tagged {
            self.full = (self.qualify)(&self.full);
        }
    }

    fn flush_text_all(&mut self) {
        if !self.buf.is_empty() {
            self.commit(self.buf.len());
        }
        self.full = (self.qualify)(&self.full);
    }

    /// Move the first `n` bytes of pending narration into the reply, and with
    /// them the [`held`] lines, right after the close of the block they waited
    /// on once this text closes it.
    ///
    /// The block is found again on every commit, never kept as an offset:
    /// `qualify` and a rewind rewrite committed content (see `finish_folded`).
    ///
    /// [`held`]: Transcript::held
    fn commit(&mut self, n: usize) {
        let open = (!self.held.is_empty()).then(|| prose::open_block(&self.full));
        let from = self.full.len();
        self.full.push_str(&self.buf[..n]);
        self.buf.drain(..n);
        let at = match open {
            None => return,
            Some(Some(start)) => match prose::block_end(&self.full[start..]) {
                Some(end) => start + end,
                None => return,
            },
            // A rewind took the block back: nothing left to wait for.
            Some(None) => from,
        };
        let held = std::mem::take(&mut self.held);
        self.full.insert_str(at, &held);
    }

    /// Un-say narration the producer abandoned (see [`AgentEvent::TextRewind`]).
    ///
    /// Removed only as an exact SUFFIX of what has been said — the pending
    /// buffer first, then across the commit boundary into committed content —
    /// so a rewind that doesn't match the tail is a no-op rather than a
    /// corruption. That is the whole safety argument: a producer that resumed
    /// instead of restarting, or text a `qualify` pass already rewrote, simply
    /// fails to match and nothing is lost. It never reaches back past a
    /// committed card, because a card can only follow text that this rewind
    /// would then fail to match.
    pub fn rewind_text(&mut self, text: &str) -> bool {
        if text.is_empty() {
            return false;
        }
        // Still wholly pending — the common case, since an aborted message is
        // usually shorter than one commit batch.
        if let Some(keep) = self.buf.len().checked_sub(text.len()) {
            if self.buf.ends_with(text) {
                self.buf.truncate(keep);
                return true;
            }
        }
        // Split across the boundary: the head landed in `full`, the tail is
        // still buffered.
        let head_len = match text.len().checked_sub(self.buf.len()) {
            Some(n) if text.ends_with(&self.buf) => n,
            _ => return false,
        };
        if !self.full.ends_with(&text[..head_len]) {
            return false;
        }
        self.full.truncate(self.full.len() - head_len);
        self.buf.clear();
        self.emitted = self.emitted.min(self.full.len());
        true
    }

    fn close_group(&mut self) {
        if self.group.is_empty() {
            return;
        }
        let card = render::run_card(
            &render::run_summary(&self.counts),
            &render::render_group(&self.group),
        );
        self.groups += 1;
        self.steps += self.group.len();
        self.last_group = (self.counts.clone(), self.group.len());
        self.full.push_str(&card);
        self.group.clear();
        // Slots are gone once committed — a result arriving after this takes
        // the orphan path instead of writing into a stale index.
        self.open.clear();
        self.counts.clear();
    }

    /// Commit everything pending: all narration, and the open tool group as a
    /// finished `{% mafold/run %}`. After this nothing is held back, which is
    /// what a caller needs before splicing its own markdoc in ([`push_raw`]) or
    /// before reading the final content.
    ///
    /// [`push_raw`]: Transcript::push_raw
    pub fn seal(&mut self) {
        self.flush_text_all();
        self.close_group();
    }

    /// [`seal`] at the END of the turn, and what [`held`] still has goes in
    /// at the end: nothing more is coming to close its block, and a card left
    /// open runs to the end of the message anyway. Not in [`seal`] itself — a
    /// hosted brain seals after every delta, mid-card.
    ///
    /// [`seal`]: Transcript::seal
    /// [`held`]: Transcript::held
    fn seal_last(&mut self) {
        self.seal();
        let held = std::mem::take(&mut self.held);
        self.full.push_str(&held);
    }

    /// Commit everything pending, then rewrite the whole reply with `f` — for
    /// a caller that must take something back out of a reply at its end (a
    /// line its model copied out of its own history). The next snapshot is a
    /// rewrite; an append-only consumer just resyncs to the new end.
    pub fn rewrite_content(&mut self, f: impl FnOnce(&str) -> String) {
        self.seal();
        self.full = f(&self.full);
        self.emitted = self.emitted.min(self.full.len());
    }

    /// The private parts of cards rendered since the last call: controlled
    /// state the poster of this reply writes onto it, as its sender, once the
    /// message is there (`render::PrivateItem`). Drained — each is handed out
    /// once.
    pub fn take_private(&mut self) -> Vec<crate::render::PrivateItem> {
        std::mem::take(&mut self.private)
    }

    /// Hand the transcript a private part of a card the CALLER drew (a hosted
    /// brain's failure card, appended after the answer): it goes out with the
    /// rest through [`Transcript::take_private`].
    pub fn keep_private(&mut self, item: crate::render::PrivateItem) {
        self.private.push(item);
    }

    /// Append markdoc the caller assembled itself — the daemon's
    /// `{% mafold/bgtasks %}` notice, or a one-line apology for something that
    /// failed out-of-band. Pending narration and the open group are committed
    /// first, so the insertion lands after everything already said instead of
    /// jumping ahead of it.
    ///
    /// Uses the partial text commit, not [`seal`]: this can fire mid-stream,
    /// and a chunk that ends inside a card tag must stay held back. A caller
    /// splicing at end-of-turn calls [`seal`] itself first.
    ///
    /// [`seal`]: Transcript::seal
    pub fn push_raw(&mut self, md: &str) {
        if let Some(tap) = self.tap.as_ref().filter(|_| !md.is_empty()) {
            tap(&AgentEvent::Text(md.to_string()));
        }
        self.insert_raw(md);
    }

    /// [`push_raw`] for an event's own line: the tap already heard the event,
    /// and hearing its line again as text would draw it twice for a driver
    /// that renders from the events.
    ///
    /// Not inside a card or a fence the model is still writing: there the line
    /// would be part of the card's page or the code. A notice that landed
    /// mid-script left an HTML card blank (2026-11-19, a watcher finishing
    /// while a 38 KB demo streamed); it waits in [`held`] for the close.
    ///
    /// [`push_raw`]: Transcript::push_raw
    /// [`held`]: Transcript::held
    fn insert_raw(&mut self, md: &str) {
        self.flush_text();
        self.close_group();
        if prose::open_block(&self.full).is_some() {
            self.held.push_str(md);
        } else {
            let held = std::mem::take(&mut self.held);
            self.full.push_str(&held);
            self.full.push_str(md);
        }
    }

    /// Start from a reply another process was writing when it died — `prior`
    /// is what that reply says ([`render::strip_trailing_generating`] of its
    /// last snapshot) — so this one goes on below it instead of over it.
    ///
    /// Its run groups count as this turn's: the fold at the end puts the WHOLE
    /// trail under one lid, labelled with all of it, the same as a reply no
    /// restart ever touched. Counted from the text, since the text is all that
    /// is left of the process that wrote it ([`render::run_groups`]).
    pub fn continue_from(&mut self, prior: &str) {
        // A brain-card reply's trail is in its live box: go on from what the
        // box holds, or the next snapshot boxes the box.
        let prior = render::live_brain_body(prior).unwrap_or(prior).trim_end();
        if prior.is_empty() {
            return;
        }
        self.push_raw(prior);
        self.full.push_str("\n\n");
        for (counts, items) in render::run_groups(prior) {
            for (k, n) in &counts {
                *self.totals.entry(k).or_insert(0) += n;
            }
            self.groups += 1;
            self.steps += items;
            self.last_group = (counts, items);
        }
    }

    /// Say where the whole output of a call is, when its card holds only the
    /// start of it ([`render::ToolStep`]'s `whole`). While its group is open.
    pub fn whole(&mut self, id: &str, at: &str) {
        if let Some(GroupItem::Step(s)) = self.open.get(id).and_then(|&i| self.group.get_mut(i)) {
            s.whole = Some(at.to_string());
        }
    }

    /// Stamp an answer into the pending `{% mafold/ask %}` card. False when
    /// there is no unanswered one.
    pub fn stamp_ask(&mut self, answer: &str) -> bool {
        render::stamp_ask_answered(&mut self.full, answer)
    }

    /// Feed one event.
    pub fn push(&mut self, ev: &AgentEvent) -> Advance {
        if let Some(tap) = &self.tap {
            tap(ev);
        }
        match ev {
            AgentEvent::Text(t) if !t.is_empty() && self.first_text_ms.is_none() => {
                self.first_text_ms = Some(self.stats_started.elapsed().as_millis() as u64);
            }
            AgentEvent::ToolCall { id, .. } => { self.stat_calls.insert(id.clone()); }
            AgentEvent::Compacted { pre_tokens, post_tokens, summary, flagged } => {
                self.compactions += 1;
                // The card `render` draws for this event names its private part
                // by the same `sid`; this is the part.
                if let Some(s) = summary {
                    let (_, item) = crate::render::compact_card(*pre_tokens, *post_tokens, true, s, flagged);
                    self.private.extend(item);
                }
            }
            _ => {}
        }
        match ev {
            AgentEvent::Stats(patch) => {
                self.stats.get_or_insert_with(Default::default).merge(patch);
                Advance::Quiet
            }
            AgentEvent::ToolStatus { id, failed } => {
                self.stat_outcomes.insert(id.clone(), *failed);
                Advance::Quiet
            }
            AgentEvent::Text(t) => {
                // Tools so far → one run card, BEFORE this narration: the
                // transcript is a time series, and text that arrived after a
                // tool call must not be printed above it.
                self.close_group();
                if !t.is_empty() && std::mem::take(&mut self.quiet_break) {
                    let said = if self.buf.is_empty() { &self.full } else { &self.buf };
                    let have = said.len() - said.trim_end_matches('\n').len();
                    let lead = t.len() - t.trim_start_matches('\n').len();
                    for _ in (have + lead)..2 {
                        self.buf.push('\n');
                    }
                }
                self.buf.push_str(t);
                if self.buf.len() >= TEXT_BATCH {
                    self.flush_text();
                }
                Advance::Streamed
            }
            // The retry is about to re-say it; drop the abandoned attempt so the
            // reply carries one copy, not one per dropped connection.
            AgentEvent::TextRewind(t) => {
                if self.rewind_text(t) {
                    Advance::Streamed
                } else {
                    Advance::Quiet
                }
            }
            // Liveness and out-of-band payloads: no content of their own.
            AgentEvent::Pulse { .. } | AgentEvent::Session(_) | AgentEvent::Image { .. } => {
                Advance::Quiet
            }
            // The interactive ask BLOCKS the turn — everything so far plus the
            // live card has to be on screen before anyone can answer it.
            AgentEvent::ToolCall { name, .. } if name.eq_ignore_ascii_case("AskUserQuestion") => {
                self.flush_text();
                self.close_group();
                if let Some(s) = render::render(ev, &mut self.names) {
                    self.full.push_str(&s);
                }
                Advance::Immediate
            }
            AgentEvent::AskAnswered(answer) => {
                if self.stamp_ask(answer) {
                    Advance::Immediate
                } else {
                    Advance::Quiet
                }
            }
            // A mid-turn correction. Lands where it arrived — after the work
            // that had already happened, before whatever it changes — which is
            // exactly what `push_raw` guarantees.
            AgentEvent::Steered(text) if !text.trim().is_empty() => {
                self.insert_raw(&render::steer_line(text));
                Advance::Immediate
            }
            AgentEvent::Steered(_) => Advance::Quiet,
            // The agent's own message went out: a seam like a steer's, where
            // it happened.
            AgentEvent::Sent(text) if !text.trim().is_empty() => {
                self.insert_raw(&render::sent_line(text));
                Advance::Immediate
            }
            AgentEvent::Sent(_) => Advance::Quiet,
            // Lands where it arrived, for the same reason a steer does: WHEN it
            // happened is part of what it says. `push_raw`, never into a group —
            // a notice that opened a group of its own is exactly how the usage
            // limit buried the answer in the trace on 2026-09-06.
            AgentEvent::Notice(text) if !text.trim().is_empty() => {
                self.insert_raw(&render::notice_line(text));
                Advance::Immediate
            }
            AgentEvent::Notice(_) => Advance::Quiet,
            AgentEvent::Done { .. } if self.quiet => {
                self.seal_last();
                Advance::Done
            }
            AgentEvent::Done { duration_ms, cost_usd, tokens } => {
                self.seal_last();
                let rendered = if let Some(stats) = self.stats.as_mut() {
                    stats.duration_ms = duration_ms.or(stats.duration_ms)
                        .or(Some(self.stats_started.elapsed().as_secs_f64() * 1000.0));
                    stats.cost_usd = cost_usd.or(stats.cost_usd);
                    if stats.cost_usd.is_some() && stats.cost_kind.is_none() {
                        stats.cost_kind = Some("reported".into());
                    }
                    // A wallet reply's bill is `wallet`, the ledger's figure. The
                    // runtime's own dollar estimate would be a second, different
                    // price for the same reply, so it isn't written at all.
                    if stats.wallet.is_some() {
                        stats.cost_usd = None;
                        stats.cost_kind = None;
                    }
                    stats.total_tokens = stats.total_tokens.or(*tokens);
                    stats.first_text_ms = stats.first_text_ms.or(self.first_text_ms);
                    stats.captured_at_ms = Some(crate::stats::now_ms());
                    stats.tool_calls = stats.tool_calls.or(Some(self.stat_calls.len() as u64));
                    // Report a failure total only if every observed call has an
                    // explicit outcome. Missing status is not success.
                    if stats.tool_errors.is_none() && stats.tool_calls == Some(self.stat_calls.len() as u64)
                        && self.stat_calls.iter().all(|id| self.stat_outcomes.contains_key(id)) {
                        stats.tool_errors = Some(self.stat_calls.iter().filter(|id| self.stat_outcomes.get(*id) == Some(&true)).count() as u64);
                    }
                    stats.compactions = stats.compactions.or(Some(self.compactions));
                    Some(render::result_with_stats(stats))
                } else { render::render(ev, &mut self.names) };
                if let Some(s) = rendered {
                    self.full.push_str(&s); // {% mafold/result %}
                }
                Advance::Done
            }
            // A notice from the producer or the driver — a usage limit, a
            // compaction — is narration, not tool work. It lands in time order
            // OUTSIDE any group (`push_raw` closes the open one first). Filed
            // into the group instead, a notice with no tool beside it opened a
            // tool-less `{% mafold/run summary="Details" %}`; and since Claude
            // Code reports its rate-limit state AFTER the final text, that
            // phantom group became the "last tool group" `finish_folded` folds
            // up to, and the answer went under the lid with the trail
            // (2026-09-06).
            AgentEvent::RateLimited { .. } | AgentEvent::Compacted { .. } => {
                match render::render(ev, &mut self.names) {
                    Some(s) => {
                        self.insert_raw(&s);
                        Advance::Immediate
                    }
                    None => Advance::Quiet,
                }
            }
            // A quiet reply's working draws nothing; what is said after it
            // starts a paragraph of its own.
            _ if self.quiet => {
                if !(self.full.is_empty() && self.buf.is_empty()) {
                    self.quiet_break = true;
                }
                Advance::Quiet
            }
            // tool / diff / bash result / thinking → into the current group.
            _ => {
                self.flush_text(); // narration before this group goes out first
                if let Some(k) = render::tool_kind(ev) {
                    *self.counts.entry(k).or_insert(0) += 1;
                    *self.totals.entry(k).or_insert(0) += 1;
                }
                match ev {
                    // The call takes a slot NOW — it paints this push, with its
                    // output still pending — and holds it for its result.
                    AgentEvent::ToolCall { id, name, input } => {
                        self.names.insert(id.clone(), name.to_lowercase());
                        self.open.insert(id.clone(), self.group.len());
                        self.group.push(GroupItem::Step(ToolStep::new(name, input)));
                    }
                    // Into the card of the call that STARTED this subagent. No
                    // slot (its group already committed, or a parent we never
                    // saw) → dropped, deliberately: a bare "Read x.rs" with
                    // nothing tying it to whose read it was is exactly the
                    // confusion this event exists to remove.
                    AgentEvent::SubagentStep { parent, text } => {
                        if let Some(&i) = self.open.get(parent) {
                            if let Some(GroupItem::Step(s)) = self.group.get_mut(i) {
                                s.note(text);
                            }
                        }
                    }
                    // Into its call's slot. No slot (the group was already
                    // committed) → fall back to a standalone output card: a
                    // result with nowhere to go is still a result the user needs.
                    AgentEvent::ToolResult { id, text } => match self.open.get(id) {
                        Some(&i) => {
                            if let Some(GroupItem::Step(s)) = self.group.get_mut(i) {
                                s.land(text);
                            }
                        }
                        None => {
                            if let Some(s) = render::render(ev, &mut self.names) {
                                self.group.push(GroupItem::Card(s));
                            }
                        }
                    },
                    _ => {
                        if let Some(s) = render::render(ev, &mut self.names) {
                            self.group.push(GroupItem::Card(s));
                        }
                    }
                }
                Advance::Immediate
            }
        }
    }

    /// The running content for a snapshot transport: everything committed plus
    /// the still-open tool group rendered LIVE, so its summary ticks
    /// "Read 1 file" → "Read 2 files" and its cards stream out one by one
    /// instead of arriving as a finished block when the group closes.
    ///
    /// Re-rendering the open group on every push is free — the group is a pure
    /// function of its items, and committing it later produces byte-identical
    /// text, so the transition is invisible.
    /// Healed on the way out ([`render::heal_open_code`]), never in `full`: the
    /// repair is a property of the message as RENDERED, and a backtick the next
    /// delta is about to close must not be paired off behind its back. A
    /// snapshot is a full rewrite, so recomputing it every push is correct by
    /// construction.
    pub fn snapshot(&self) -> String {
        let live = if self.group.is_empty() {
            render::heal_open_code(&self.full)
        } else {
            render::heal_open_code(&format!(
                "{}{}",
                self.full,
                render::run_card(
                    &render::run_summary(&self.counts),
                    &render::render_group(&self.group),
                )
            ))
        };
        if self.brain { boxed(&live) } else { live }
    }

    /// [`Transcript::snapshot`] with the driver's live `generating` tag where
    /// this reply's shape keeps it: under the transcript, or over the brain
    /// card's box ([`render::with_generating`]).
    pub fn live(&self, generating: &str) -> String {
        render::with_generating(&self.snapshot(), generating, self.brain)
    }

    /// Content committed since the last call — the append-only view, for a
    /// transport that streams deltas instead of pushing snapshots.
    ///
    /// Only COMMITTED content is returned: an open tool group stays pending
    /// until it closes, so a consumer that can never un-say anything is never
    /// shown a card that is going to change. Pair it with the default text
    /// policy — a policy that REWRITES already-committed content has nothing
    /// an append-only consumer can do about it, and the cursor just resyncs to
    /// the new end.
    pub fn take_committed(&mut self) -> String {
        if self.emitted > self.full.len() {
            self.emitted = self.full.len();
        }
        while self.emitted < self.full.len() && !self.full.is_char_boundary(self.emitted) {
            self.emitted += 1;
        }
        let out = self.full[self.emitted..].to_string();
        self.emitted = self.full.len();
        out
    }

    /// Everything committed so far, without closing anything.
    pub fn content(&self) -> &str {
        &self.full
    }

    /// Terminal: commit everything pending and hand back the final markdoc.
    ///
    /// After a `Done` this is just a read. Its real job is the stream that ends
    /// WITHOUT one — an error, a kill — where the pending narration and the
    /// half-built group are still the best record of what happened.
    pub fn finish(&mut self) -> String {
        self.seal_last();
        render::heal_open_code(&self.full)
    }

    /// Terminal, with the turn's working trail FOLDED into one
    /// `{% mafold/trace %}` — the finished shape of a reply for a transport that
    /// can rewrite what it already sent (the daemon's draft snapshots).
    ///
    /// Everything up to and including the last tool group goes under the lid;
    /// the closing answer, and the end-of-turn cards that come after it
    /// (`{% mafold/bgtasks %}`, `{% mafold/result %}`), stay in the open. So a
    /// finished reply reads as: **the answer**, plus one pill you can lift if
    /// you want to see how it got there.
    ///
    /// It declines in the two cases where a lid would cost more than it saves:
    ///
    ///   * **Nothing to hide** — a single tool group and no interim narration is
    ///     already one pill. Folding it just buries it one tap deeper.
    ///   * **Nothing left over** — a turn that ends ON its tool work, with no
    ///     closing sentence, would fold to an empty message. There it folds one
    ///     group SHALLOWER, so the last thing that happened stays visible — and
    ///     when there is no EARLIER group to take its place under the lid, it
    ///     doesn't fold at all. A lid is a promise about what is inside it; one
    ///     holding only narration, labelled with work that is sitting in the
    ///     open below it, is worse than no lid.
    pub fn finish_folded(&mut self) -> String {
        if self.brain {
            return self.finish_brain();
        }
        self.seal_last();
        if let Some(full) = answer_after_memory(&self.full) {
            self.full = full;
        }
        // Live shape is the fallback everywhere below, so a turn that shouldn't
        // fold takes exactly the path it always took.
        let plain = |s: &str| render::heal_open_code(s);
        if self.groups == 0 {
            return plain(&self.full);
        }
        // The trail ends after the last group card. Found by searching rather
        // than by an offset recorded when the group closed: `qualify` rewrites
        // committed content, and an offset that survives one rewrite but not the
        // next is a panic waiting on a char boundary.
        const CLOSE: &str = "{% /mafold/run %}";
        let Some(i) = self.full.rfind(CLOSE) else {
            return plain(&self.full);
        };
        let after_last = i + CLOSE.len();
        let head = &self.full[..after_last];
        let tail = &self.full[after_last..];
        // Is there an ANSWER outside the fold? Prose counts, and so does a card
        // the MODEL produced — a turn whose whole reply is one `{% mafold/html %}`
        // answered in cards, not in sentences. What doesn't count is what the
        // driver and the producer wrote on their own behalf: the end-of-turn
        // stamp, and the notice lines (a usage limit, a compaction, a steer
        // seam). Fold everything and those would be the entire message.
        let has_answer =
            !render::strip_notices(&render::strip_cards(tail)).trim().is_empty() || has_own_card(tail);
        let (head, tail, counts, steps) = if has_answer {
            (head, tail, self.totals.clone(), self.steps)
        } else {
            // Fold one group shallower so the last thing that happened stays on
            // screen — but only when an EARLIER group is left to go under the
            // lid. With a single group there is none, and folding anyway put the
            // narration alone under a lid still labelled with the whole turn's
            // work, while the group that lid named sat outside it: two pills,
            // "Read 4 files · 4 步" above a "Read 4 files" it did not contain,
            // and the sentence unreachable behind a lid with nothing to open.
            // (Field case: conv 00e24642, 2026-09-15 11:22:15Z — one sentence,
            // one group of four Reads, stopped before any answer.)
            if self.groups < 2 {
                return plain(&self.full);
            }
            match head.rfind("\n{% mafold/run ") {
                Some(j) if j > 0 => {
                    // The group that moves OUT leaves the lid's summary with it
                    // — a trail that says "read 6 files" must hold six, not four
                    // of its own plus two on show underneath it.
                    let mut counts = self.totals.clone();
                    for (k, n) in &self.last_group.0 {
                        if let Some(v) = counts.get_mut(k) {
                            *v = v.saturating_sub(*n);
                        }
                    }
                    counts.retain(|_, n| *n > 0);
                    let steps = self.steps.saturating_sub(self.last_group.1);
                    // …and so does what was said in the same breath: the lid
                    // closes where the group BEFORE it ended, not where the last
                    // one starts. Cut at the start and a model that wrote its
                    // answer and then made one more call (naming the channel)
                    // had that answer shut under the lid, the call's pill the
                    // only thing left on show. (Field case: conv df712566,
                    // 2026-10-10 00:46Z — rescued only by having one group.)
                    let cut = self.full[..j].rfind(CLOSE).map_or(j, |k| k + CLOSE.len());
                    (&self.full[..cut], &self.full[cut..], counts, steps)
                }
                _ => return plain(&self.full),
            }
        };
        // A lone group with no interim narration is already the pill this would
        // make. (Measured on the trail alone — the answer outside it is not
        // what the lid is for.)
        if self.groups < 2 && render::strip_cards(head).trim().is_empty() {
            return plain(&self.full);
        }
        // Healed as its own document: an unbalanced fence inside the trail must
        // be closed INSIDE the card, or the client parses the rest of the body
        // as code and the nested cards vanish.
        let summary = render::run_summary(&counts);
        let folded = render::trace_card(&summary, steps, &plain(head));
        format!("{folded}{}", plain(tail))
    }

    /// [`Transcript::finish_folded`] in the brain card's shape: the whole trail
    /// folded in one `{% mafold/brain %}` where the box stood, the answer in
    /// the open under it, then the end-of-turn stamps (ops 11-13: "steps还是
    /// 放到顶部比较合适" — at first the fold went under the answer). The work
    /// stays one tap away instead of going with the box.
    ///
    /// The answer is what was said after the last tool group. With nothing
    /// said there — the agent told the room everything in its own messages —
    /// the trail's last notes go in the fold too, and the fold is the reply.
    /// A lone group with nothing beside it is already one row: it goes over
    /// the answer as it is, not as a fold holding a fold.
    fn finish_brain(&mut self) -> String {
        self.seal_last();
        if let Some(full) = answer_after_memory(&self.full) {
            self.full = full;
        }
        let plain = |s: &str| render::heal_open_code(s);
        if self.groups == 0 {
            return plain(&self.full);
        }
        const CLOSE: &str = "{% /mafold/run %}";
        let Some(i) = self.full.rfind(CLOSE) else {
            return plain(&self.full);
        };
        let after_last = i + CLOSE.len();
        let tail = &self.full[after_last..];
        let (said, stamps) = tail.split_at(stamps_at(tail));
        let has_answer =
            !render::strip_notices(&render::strip_cards(said)).trim().is_empty() || has_own_card(said);
        let (trail, answer) = if has_answer {
            (&self.full[..after_last], said)
        } else {
            (&self.full[..after_last + said.len()], "")
        };
        let fold = if self.groups < 2 && render::strip_cards(trail).trim().is_empty() {
            format!("\n{}\n", plain(trail).trim())
        } else {
            render::brain_done_card(&render::run_summary(&self.totals), self.steps, &plain(trail).trim_start_matches('\n'))
        };
        let answer = plain(answer);
        let answer = answer.trim();
        if answer.is_empty() {
            format!("{}{}", fold.trim_start(), plain(stamps))
        } else {
            format!("{}\n\n{answer}\n{}", fold.trim(), plain(stamps))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: serde_json::Value) -> AgentEvent {
        AgentEvent::ToolCall { id: id.into(), name: name.into(), input }
    }
    fn result(id: &str, text: &str) -> AgentEvent {
        AgentEvent::ToolResult { id: id.into(), text: text.into() }
    }

    /// The whole point of the slot model: a call and its result are ONE card,
    /// even though they arrive as two events with other events in between.
    #[test]
    fn a_call_and_its_result_are_one_card() {
        let mut t = Transcript::new();
        assert_eq!(t.push(&call("a", "Bash", json!({"command":"pnpm test"}))), Advance::Immediate);
        assert_eq!(t.push(&result("a", "42 passed")), Advance::Immediate);
        let md = t.finish();
        assert_eq!(md.matches("{% mafold/tool").count(), 1, "{md}");
        assert!(md.contains("pnpm test") && md.contains("42 passed"), "{md}");
        assert!(md.contains("{% mafold/run summary=\"Ran 1 shell command\""), "{md}");
    }

    /// A quiet reply is only what was said and the cards the model wrote: no
    /// run card, no fold, no stamp — and what came after a step still starts
    /// a paragraph of its own, not glued to the sentence before it.
    #[test]
    fn a_step_says_where_its_whole_output_is() {
        let mut tx = Transcript::new();
        tx.push(&call("t1", "Bash", json!({ "command": "cargo test" })));
        tx.whole("t1", "abc.json#0");
        tx.push(&result("t1", "first line"));
        tx.push(&call("t2", "apply_patch", json!({ "file_path": "a.rs", "unified_diff": "--- a.rs\n+++ a.rs\n@@ -1,2 +1,2 @@\n same\n-old\n+new\n" })));
        tx.whole("t2", "abc.json#1");
        let md = tx.finish();
        assert!(md.contains("{% mafold/tool whole=\"abc.json#0\" name=\"Bash\""), "{md}");
        assert!(md.contains("{% mafold/diff whole=\"abc.json#1\" file=\"a.rs\" tool=\"apply_patch\" added=1 removed=1 %}\n same\n-old\n+new\n"), "{md}");
    }

    #[test]
    fn a_quiet_reply_shows_what_was_said_and_none_of_its_working() {
        let mut t = Transcript::new().quiet();
        t.push(&AgentEvent::Stats(crate::RunStats::default()));
        assert_eq!(t.push(&call("a", "show_menu", json!({"done":"look"}))), Advance::Quiet);
        assert_eq!(t.push(&result("a", "The menu goes under your reply")), Advance::Quiet);
        t.push(&AgentEvent::Text("Hi linsky，我是 camellia。".into()));
        t.push(&call("b", "open_url", json!({"url":"https://example.com"})));
        t.push(&result("b", "page text"));
        t.push(&AgentEvent::Text("看完了。\n{% mafold/html %}<b>toy</b>{% /mafold/html %}".into()));
        t.push(&call("c", "make_toy", json!({"kind":"gomoku"})));
        t.push(&AgentEvent::Text("\n\n点一个就行".into()));
        assert_eq!(t.push(&AgentEvent::Done { duration_ms: Some(2300.0), cost_usd: None, tokens: Some(23_400) }), Advance::Done);
        let md = t.finish_folded();
        assert_eq!(
            md,
            "Hi linsky，我是 camellia。\n\n看完了。\n{% mafold/html %}<b>toy</b>{% /mafold/html %}\n\n点一个就行"
        );
        // The same events, not quiet: the working is there.
        let mut loud = Transcript::new();
        loud.push(&AgentEvent::Stats(crate::RunStats::default()));
        loud.push(&AgentEvent::Text("Hi.".into()));
        loud.push(&call("a", "show_menu", json!({})));
        loud.push(&AgentEvent::Done { duration_ms: Some(1.0), cost_usd: None, tokens: None });
        let md = loud.finish_folded();
        assert!(md.contains("{% mafold/run") && md.contains("{% mafold/result"), "{md}");
    }

    /// Narration that arrives AFTER a tool call must print after it. A
    /// transcript is a time series; reordering it is a lie about what happened.
    #[test]
    fn narration_after_a_group_stays_after_it() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Looking at the tests.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x\ny"));
        t.push(&AgentEvent::Text("They pass.".into()));
        let md = t.finish();
        let intro = md.find("Looking at").expect("intro");
        let group = md.find("{% mafold/run").expect("group");
        let outro = md.find("They pass").expect("outro");
        assert!(intro < group && group < outro, "{md}");
    }

    /// An append-only consumer must never be handed a card that will change:
    /// the open group is withheld until it closes.
    #[test]
    fn take_committed_withholds_an_open_group() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Building.".into()));
        t.flush_text();
        assert_eq!(t.take_committed(), "Building.");

        t.push(&call("a", "Bash", json!({"command":"make"})));
        assert_eq!(t.take_committed(), "", "an open group must not be emitted");

        t.push(&result("a", "ok"));
        assert_eq!(t.take_committed(), "", "still open");

        // Narration closes the group.
        t.push(&AgentEvent::Text("Done.".into()));
        let out = t.take_committed();
        assert!(out.contains("{% mafold/run"), "{out}");
        assert!(out.contains("make") && out.contains("ok"), "{out}");
        // …and the group is never handed over twice.
        let rest = t.finish();
        assert_eq!(rest.matches("{% mafold/run").count(), 1, "{rest}");
    }

    /// Successive `take_committed` calls PARTITION the content: concatenating
    /// every chunk reproduces the final message exactly — no byte dropped, none
    /// emitted twice. This is the invariant the append-only transport rests on.
    #[test]
    fn take_committed_partitions_the_content() {
        let mut t = Transcript::new();
        let mut seen = String::new();

        t.push(&AgentEvent::Text("one ".into()));
        t.flush_text();
        seen.push_str(&t.take_committed());

        t.push(&call("a", "Read", json!({"file_path": "b.rs"})));
        t.push(&result("a", "1\n2\n3"));
        t.push(&AgentEvent::Text("two".into())); // closes the group
        seen.push_str(&t.take_committed());

        t.push(&AgentEvent::Done { duration_ms: Some(500.0), cost_usd: None, tokens: None });
        seen.push_str(&t.take_committed());

        assert_eq!(seen, t.finish(), "chunks must reassemble into the final message");
        assert_eq!(t.take_committed(), "", "nothing left over");
    }

    /// `finish` is a read, not a drain — it returns the WHOLE message even
    /// after chunks have been taken.
    #[test]
    fn finish_returns_everything_regardless_of_takes() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("hello".into()));
        t.flush_text();
        assert_eq!(t.take_committed(), "hello");
        assert_eq!(t.finish(), "hello");
    }

    /// Multi-byte content must not panic the cursor.
    #[test]
    fn take_committed_is_utf8_safe() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("正在生成并部署 app…".into()));
        t.flush_text();
        assert_eq!(t.take_committed(), "正在生成并部署 app…");
        assert_eq!(t.take_committed(), "");
    }

    /// `Done` closes everything and stamps the result card last.
    #[test]
    fn done_seals_and_stamps_the_result() {
        let mut t = Transcript::new();
        t.push(&call("a", "Bash", json!({"command":"ls"})));
        t.push(&result("a", "src"));
        let adv = t.push(&AgentEvent::Done {
            duration_ms: Some(18_300.0),
            cost_usd: None,
            tokens: Some(4200),
        });
        assert_eq!(adv, Advance::Done);
        let md = t.finish();
        let group = md.find("{% mafold/run").expect("group");
        let res = md.find("{% mafold/result").expect("result");
        assert!(group < res, "the result stamp goes last: {md}");
        assert!(md.contains("duration=\"18.3s\"") && md.contains("tokens=\"4.2K\""), "{md}");
    }

    /// Spliced markdoc lands after everything already said — and, at
    /// end-of-turn, before the result stamp.
    #[test]
    fn push_raw_lands_in_order() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Kicked off a watcher.".into()));
        t.push(&call("a", "Bash", json!({"command":"tail -f log"})));
        t.seal();
        t.push_raw("\n{% mafold/bgtasks %}\ntail -f log\n{% /mafold/bgtasks %}\n");
        t.push(&AgentEvent::Done { duration_ms: Some(1000.0), cost_usd: None, tokens: None });
        let md = t.finish();
        let group = md.find("{% mafold/run").expect("group");
        let bg = md.find("{% mafold/bgtasks").expect("bgtasks");
        let res = md.find("{% mafold/result").expect("result");
        assert!(group < bg && bg < res, "{md}");
    }

    /// A result whose group already closed still shows up — as a standalone
    /// card, never dropped.
    #[test]
    fn an_orphan_result_is_not_lost() {
        let mut t = Transcript::new();
        t.push(&call("a", "Bash", json!({"command":"echo hi"})));
        t.push(&AgentEvent::Text("meanwhile…".into())); // closes the group
        t.push(&result("a", "hi"));
        let md = t.finish();
        assert!(md.contains("{% mafold/bash %}"), "orphan bash output card missing: {md}");
        assert!(md.contains("hi"), "{md}");
    }

    /// The text policy is honoured: a producer that holds back a half tag sees
    /// it stay in the buffer, and the qualifier runs on what lands.
    #[test]
    fn the_text_policy_holds_back_and_qualifies() {
        fn boundary(buf: &str) -> usize {
            // Hold back anything from an unclosed `{%` onward.
            match buf.rfind("{%") {
                Some(i) if !buf[i..].contains("%}") => i,
                _ => buf.len(),
            }
        }
        fn qualify(full: &str) -> String {
            full.replace("{% html %}", "{% mafold/html %}") // LINT-IGNORE
        }
        let mut t = Transcript::with_text_policy(boundary, qualify);
        t.push(&AgentEvent::Text("see this {% ht".into())); // LINT-IGNORE
        t.flush_text();
        assert_eq!(t.content(), "see this ", "half a tag must not commit");
        t.push(&AgentEvent::Text("ml %} done".into()));
        let md = t.finish();
        assert!(md.contains("{% mafold/html %}"), "not qualified: {md}");
        assert!(!md.contains("see this {% html"), "{md}"); // LINT-IGNORE
    }

    /// The snapshot shows the open group live; committing it later changes
    /// nothing visible.
    #[test]
    fn the_snapshot_shows_the_open_group_and_commits_identically() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Checking.".into()));
        t.flush_text();
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        let live = t.snapshot();
        assert!(live.contains("{% mafold/run summary=\"Read 1 file\""), "{live}");
        t.push(&call("b", "Read", json!({"file_path": "b.rs"})));
        let live2 = t.snapshot();
        assert!(live2.contains("summary=\"Read 2 files\""), "summary must tick: {live2}");
        let committed = t.finish();
        assert_eq!(committed, live2, "committing an open group is visually seamless");
    }

    /// The 2026-08-15 regression, end to end: the API drops mid-response twice,
    /// claude re-streams the same sentence from its first token each time, and
    /// the reply must still carry ONE copy of it.
    #[test]
    fn a_retried_message_is_not_said_twice() {
        let mut t = Transcript::new();
        // Attempt 1, cut off.
        t.push(&AgentEvent::Text("Now the".into()));
        t.push(&AgentEvent::TextRewind("Now the".into()));
        // Attempt 2, cut off further along.
        t.push(&AgentEvent::Text("Now the RN twin — first `T".into()));
        t.push(&AgentEvent::TextRewind("Now the RN twin — first `T".into()));
        // Attempt 3 lands.
        t.push(&AgentEvent::Text("Now the RN twin — first `TextArea` grows.".into()));
        let md = t.finish();
        assert_eq!(md, "Now the RN twin — first `TextArea` grows.", "{md}");
        assert_eq!(md.matches("Now the").count(), 1, "one copy, not one per retry: {md}");
    }

    /// A rewind survives the commit boundary: half the abandoned attempt may
    /// already be committed when the retry starts.
    #[test]
    fn a_rewind_reaches_across_the_commit_boundary() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("hello ".into()));
        t.flush_text(); // "hello " is committed; the rest will be buffered
        t.push(&AgentEvent::Text("world".into()));
        assert!(t.rewind_text("hello world"), "must match across full+buf");
        assert_eq!(t.finish(), "");
    }

    /// The safety property: a rewind that is NOT the exact tail changes nothing.
    /// Un-saying the wrong bytes is worse than leaving a duplicate.
    #[test]
    fn a_rewind_that_does_not_match_the_tail_is_a_no_op() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("kept".into()));
        assert_eq!(t.push(&AgentEvent::TextRewind("something else".into())), Advance::Quiet);
        assert!(!t.rewind_text(""), "an empty rewind is not a removal");
        assert_eq!(t.finish(), "kept");
    }

    /// One odd backtick in narration must not un-render the cards below it —
    /// the other half of the same incident, where 95% of a 20k message spilled
    /// into the bubble as raw text.
    #[test]
    fn an_unbalanced_backtick_does_not_swallow_the_cards_below_it() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Now theNow the RN twin — first `TNow the RN twin — first `TextArea` gains the same `grow` contract:".into()));
        t.push(&call("a", "Bash", json!({ "command": "pnpm test" })));
        t.push(&result("a", "ok"));
        let md = t.finish();
        let head = md.split("{% mafold/run").next().expect("narration");
        assert_eq!(head.matches('`').count() % 2, 0, "code span left open: {md}");
        assert!(md.contains("{% mafold/run"), "{md}");
        // The live snapshot is healed the same way — the user reads THAT first.
        let mut t2 = Transcript::new();
        t2.push(&AgentEvent::Text("Now theNow the RN twin — first `TNow the RN twin — first `TextArea` gains the same `grow` contract:".into()));
        t2.push(&call("a", "Bash", json!({ "command": "pnpm test" })));
        let live = t2.snapshot();
        assert_eq!(
            live.split("{% mafold/run").next().unwrap().matches('`').count() % 2,
            0,
            "{live}"
        );
    }

    /// Liveness events carry no content — they must not disturb the transcript.
    #[test]
    fn heartbeats_are_content_free() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("hi".into()));
        t.flush_text();
        let before = t.content().to_string();
        assert_eq!(t.push(&AgentEvent::Pulse { chars: 120, tokens: Some(9) }), Advance::Quiet);
        assert_eq!(t.push(&AgentEvent::Session("sess-1".into())), Advance::Quiet);
        assert_eq!(
            t.push(&AgentEvent::Image { path: std::path::PathBuf::from("/tmp/x.png") }),
            Advance::Quiet
        );
        assert_eq!(t.content(), before);
    }
}

/// The fold: what a FINISHED reply looks like once its working trail goes under
/// one lid. Every case is stated against the live shape, because the fold is
/// only ever allowed to move content — never to lose it.
#[cfg(test)]
mod fold_tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: serde_json::Value) -> AgentEvent {
        AgentEvent::ToolCall { id: id.into(), name: name.into(), input }
    }
    fn result(id: &str, text: &str) -> AgentEvent {
        AgentEvent::ToolResult { id: id.into(), text: text.into() }
    }
    fn done() -> AgentEvent {
        AgentEvent::Done { duration_ms: Some(1.0), cost_usd: None, tokens: Some(10) }
    }

    /// A working turn: narration, tools, narration, tools, then the answer. The
    /// answer stays in the open; everything before it goes under the lid, in the
    /// order it happened.
    #[test]
    fn the_trail_folds_and_the_answer_stays_out() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Let me look at the tests.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x\ny"));
        t.push(&AgentEvent::Text("Now running them.".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "50 passed"));
        t.push(&AgentEvent::Text("All 50 pass.".into()));
        t.push(&done());
        let md = t.finish_folded();

        let open = md.find("{% mafold/trace").expect("folded");
        let close = md.find("{% /mafold/trace %}").expect("lid closed");
        let answer = md.find("All 50 pass").expect("answer");
        assert!(open < close && close < answer, "answer must be outside the lid:\n{md}");
        for hidden in ["Let me look", "Now running", "cargo test", "{% mafold/run"] {
            let at = md.find(hidden).unwrap_or_else(|| panic!("{hidden} lost:\n{md}"));
            assert!(at > open && at < close, "{hidden} escaped the lid:\n{md}");
        }
        // The end-of-turn stamp is the driver's, and it belongs after the reply.
        assert!(md.find("{% mafold/result").expect("stamp") > answer, "{md}");
    }

    /// A turn a restart cut in two finishes looking like one that ran straight
    /// through: the process that picks it up starts from what the reply already
    /// says (`continue_from`), and the lid covers — and counts — the work done
    /// before the cut as well as after it. Both shapes of the second half: more
    /// tools, and only the answer.
    #[test]
    fn a_turn_continued_after_a_restart_folds_like_one_that_never_stopped() {
        let before = |t: &mut Transcript| {
            t.push(&AgentEvent::Text("Let me look at the tests.".into()));
            t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
            t.push(&result("a", "x\ny"));
            t.push(&AgentEvent::Thinking("which one fails".into()));
            t.push(&AgentEvent::Text("Now running them.".into()));
            t.push(&call("b", "Bash", json!({"command": "cargo test"})));
            // Output that looks like markup is escaped into its card's body —
            // it is not an item of the group.
            t.push(&result("b", "{% mafold/run summary=\"x\" %}\n49 passed, 1 failed"));
        };
        let more_tools = |t: &mut Transcript| {
            t.push(&AgentEvent::Text("Fixing the one that fails.".into()));
            t.push(&call("c", "Edit", json!({"file_path": "a.rs", "old_string": "a", "new_string": "b"})));
            t.push(&result("c", "ok"));
            t.push(&AgentEvent::Text("All 50 pass.".into()));
            t.push(&done());
        };
        let answer_only = |t: &mut Transcript| {
            t.push(&AgentEvent::Text("All 50 pass.".into()));
            t.push(&done());
        };
        let lid = |md: &str| {
            let open = md.find("{% mafold/trace").unwrap_or_else(|| panic!("not folded:\n{md}"));
            let tag = &md[open..open + md[open..].find("%}").unwrap()];
            let close = md.find("{% /mafold/trace %}").unwrap();
            let answer = md.find("All 50 pass").unwrap();
            assert!(close < answer, "answer under the lid:\n{md}");
            assert!(md.find("Let me look").unwrap() < close, "trail before the cut escaped the lid:\n{md}");
            tag.to_string()
        };
        for second in [&more_tools as &dyn Fn(&mut Transcript), &answer_only] {
            let mut straight = Transcript::new();
            before(&mut straight);
            second(&mut straight);

            let mut killed = Transcript::new();
            before(&mut killed);
            // What the draft said when its daemon died: the live snapshot, the
            // open group rendered as a run card like every other push.
            let said = killed.snapshot();
            let mut picked_up = Transcript::new();
            picked_up.continue_from(&said);
            second(&mut picked_up);

            assert_eq!(lid(&picked_up.finish_folded()), lid(&straight.finish_folded()));
        }
    }

    /// Nothing written yet is nothing to continue from.
    #[test]
    fn continuing_from_an_empty_reply_is_a_fresh_one() {
        let mut t = Transcript::new();
        t.continue_from("  \n");
        t.push(&AgentEvent::Text("hi".into()));
        let mut fresh = Transcript::new();
        fresh.push(&AgentEvent::Text("hi".into()));
        assert_eq!(t.finish_folded(), fresh.finish_folded());
    }

    /// The pill says what the WHOLE turn did, not what its last group did.
    #[test]
    fn the_summary_counts_every_group() {
        let mut t = Transcript::new();
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("and then".into()));
        t.push(&call("b", "Read", json!({"file_path": "b.rs"})));
        t.push(&result("b", "y"));
        t.push(&AgentEvent::Text("done".into()));
        let md = t.finish_folded();
        assert!(md.contains("summary=\"Read 2 files\""), "{md}");
        assert!(md.contains("steps=\"2\""), "{md}");
    }

    /// One group and nothing said around it is ALREADY one pill. A lid over it
    /// only buries the tools a tap deeper.
    #[test]
    fn a_lone_group_is_left_alone() {
        let mut t = Transcript::new();
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("Here it is.".into()));
        t.push(&done());
        let md = t.finish_folded();
        assert!(!md.contains("mafold/trace"), "nothing to hide:\n{md}");
        assert!(md.contains("{% mafold/run"), "{md}");
    }

    /// …but one group WITH interim narration in front of it does fold: the
    /// narration is the length being complained about.
    #[test]
    fn a_lone_group_with_narration_folds() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("First I'll check the file.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("Here it is.".into()));
        t.push(&done());
        let md = t.finish_folded();
        let open = md.find("{% mafold/trace").expect("folded");
        let close = md.find("{% /mafold/trace %}").expect("lid");
        assert!(md.find("First I'll check").unwrap() > open, "{md}");
        assert!(md.find("Here it is").unwrap() > close, "{md}");
    }

    /// A turn that ends ON its tool work has no answer to leave outside. Folding
    /// at the last group would produce an empty message, so it folds one group
    /// shallower and the last thing that happened stays on screen.
    #[test]
    fn a_turn_that_ends_on_tools_keeps_its_last_group_visible() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Fixing it.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("Now the edit.".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        assert!(md.find("cargo test").expect("last group") > close, "{md}");
        assert!(md.find("Fixing it").expect("early narration") < close, "{md}");
        // The sentence that introduced the last group goes out with it.
        assert!(md.find("Now the edit").expect("its narration") > close, "{md}");
        // The group left on show is no longer the lid's to claim: the trail
        // holds the Read and says so, and the Bash below it is counted once.
        let lid = &md[..close];
        assert!(lid.contains("summary=\"Read 1 file\""), "lid over-claims:\n{md}");
        assert!(lid.contains("steps=\"1\""), "lid over-counts:\n{md}");
    }

    /// The 2026-09-15 double pill (conv 00e24642, 11:22:15Z): one sentence, one
    /// group of four Reads, and the user hit stop before any answer. Folding
    /// "one shallower" had no earlier group to fall back on, so the lid closed
    /// over the sentence alone while still labelled "Read 4 files · 4 步" — and
    /// the group it named sat in the open right underneath, an identical pill.
    /// A lid with no group under it is not a lid; don't fold.
    #[test]
    fn narration_and_a_single_group_do_not_fold_into_two_pills() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("又崩了？我先看你的截图，同时拉新的日志。".into()));
        for i in 0..4 {
            let id = format!("r{i}");
            t.push(&call(&id, "Read", json!({ "file_path": format!("/a/{i}") })));
            t.push(&result(&id, ""));
        }
        let md = t.finish_folded(); // no Done: the turn was killed mid-flight
        assert!(!md.contains("mafold/trace"), "a lid with nothing under it:\n{md}");
        assert_eq!(md.matches("{% mafold/run ").count(), 1, "two pills:\n{md}");
        assert!(md.contains("又崩了"), "narration must stay readable:\n{md}");
    }

    /// The same shape one group further along still folds — there IS an earlier
    /// group to put under the lid, which is what the shallower fold is for.
    #[test]
    fn two_groups_and_no_answer_still_fold_shallower() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("先看文件。".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("再跑测试。".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        let md = t.finish_folded();
        let open = md.find("{% mafold/trace").expect("folded");
        let close = md.find("{% /mafold/trace %}").expect("lid");
        assert!(md[open..close].contains("{% mafold/run "), "lid holds a group:\n{md}");
        assert!(md.find("cargo test").unwrap() > close, "{md}");
    }

    /// The answer written in the same step as one last call — a hosted agent
    /// replying and then naming its untitled channel — with nothing said after
    /// the call. The answer is the reply; it must not go under the lid with the
    /// research, leaving only the naming pill on show. (Field shape: conv
    /// df712566, 2026-10-10 00:46Z, which escaped only by having one group.)
    #[test]
    fn an_answer_given_with_the_last_call_stays_in_the_open() {
        let mut t = Transcript::new();
        t.push(&call("s", "web_search", json!({"query": "台北市長 民調"})));
        t.push(&result("s", "3014 chars"));
        t.push(&call("o", "open_url", json!({"url": "https://example.com/poll"})));
        t.push(&result("o", "2110 chars"));
        t.push(&AgentEvent::Text("最新一份是 TVBS 10 月 8 日的：蒋 49%，沈 41%。".into()));
        t.push(&call("n", "name_channel", json!({"name": "台北市长选举民调"})));
        t.push(&result("n", "Named the channel #台北市长选举民调."));
        t.push(&done());
        let md = t.finish_folded();
        let open = md.find("{% mafold/trace").expect("folded");
        let close = md.find("{% /mafold/trace %}").expect("lid");
        let answer = md.find("最新一份是 TVBS").expect("answer kept");
        assert!(answer > close, "the answer went under the lid:\n{md}");
        assert!(md.find("name=\"name_channel\"").unwrap() > answer, "{md}");
        assert!(md[open..close].contains("web_search"), "the research is the lid's:\n{md}");
        assert!(md[open..close].contains("steps=\"2\""), "lid counts its own two steps:\n{md}");
    }

    /// Research, the whole answer (its rows in a fold card), a memory save, a
    /// sign-off: ops's Agora question, 12-28 (msg 1c5f851c). The answer and the
    /// sign-off are both on show; the save is counted with the other steps.
    #[test]
    fn a_memory_save_after_the_answer_does_not_bury_it() {
        for brain in [false, true] {
            let mut t = Transcript::new();
            t.set_brain(brain);
            t.push(&AgentEvent::Text("我先查一下。".into()));
            t.push(&call("s", "web_search", json!({"query": "声网 创始团队"})));
            t.push(&result("s", "3014 chars"));
            t.push(&AgentEvent::Text("声网的创始人是赵斌，团队主要来自 YY 和 WebEx。\n\n{% mafold/fold %}\nrow|上市|2020 年\n纳斯达克，代码 API\n{% /mafold/fold %}\n".into()));
            t.push(&AgentEvent::Thinking("worth a note".into()));
            t.push(&call("m", "memory_write", json!({"path": "notes/agora.md"})));
            t.push(&result("m", "saved"));
            t.push(&AgentEvent::Text("已整理好（要点见上）。".into()));
            t.push(&done());
            let md = t.finish_folded();
            let lid = if brain { "{% /mafold/brain %}" } else { "{% /mafold/trace %}" };
            let close = md.find(lid).unwrap_or_else(|| panic!("folded:\n{md}"));
            let at = |s: &str| md.find(s).unwrap_or_else(|| panic!("{s} lost:\n{md}"));
            assert!(at("我先查一下") < close && at("web_search") < close && at("memory_write") < close, "{md}");
            assert!(close < at("声网的创始人") && at("声网的创始人") < at("{% mafold/fold %}"), "{md}");
            assert!(at("{% /mafold/fold %}") < at("要点见上") && at("要点见上") < at("{% mafold/result"), "{md}");
            assert!(md[..close].contains("steps=\"3\""), "search, thinking and save:\n{md}");
            // Settled is settled: finishing again changes nothing.
            assert_eq!(md, t.finish_folded());
        }
    }

    /// Nothing said after the save: what came before it is the reply.
    #[test]
    fn a_reply_that_ends_on_a_memory_save_stays_in_the_open() {
        for brain in [false, true] {
            let mut t = Transcript::new();
            t.set_brain(brain);
            t.push(&AgentEvent::Text("Got it, conclusion first from now on.".into()));
            t.push(&call("r", "memory_read", json!({"path": "notes/style.md"})));
            t.push(&result("r", "x"));
            t.push(&AgentEvent::Text("\n".into()));
            t.push(&call("m", "mcp__mafold__memory_write", json!({"path": "notes/style.md"})));
            t.push(&result("m", "saved"));
            t.push(&done());
            let md = t.finish_folded();
            let said = md.find("Got it").expect("reply");
            assert!(md.rfind("{% /mafold/run %}").unwrap() < said, "{md}");
            assert!(!md[said..].contains("{% /mafold/trace") && !md[said..].contains("{% /mafold/brain"), "{md}");
        }
    }

    /// Saving first, then answering, folds as before; so does any other tool
    /// after an interim note.
    #[test]
    fn a_line_before_a_memory_save_or_other_work_still_folds() {
        for tool in ["memory_write", "web_search"] {
            let mut t = Transcript::new();
            t.push(&call("s", "web_search", json!({"query": "x"})));
            t.push(&result("s", "y"));
            let interim = if tool == "memory_write" { "I'll note that first." } else { "Found the first half; now looking for the second half of it." };
            t.push(&AgentEvent::Text(interim.into()));
            t.push(&call("m", tool, json!({"path": "notes/x.md"})));
            t.push(&result("m", "ok"));
            t.push(&AgentEvent::Text("The launch is on 14 March, so book the venue now.".into()));
            t.push(&done());
            let md = t.finish_folded();
            let close = md.find("{% /mafold/trace %}").expect("folded");
            assert!(md.find(interim).unwrap() < close, "{md}");
            assert!(md.find("The launch is on").unwrap() > close, "{md}");
        }
    }

    /// A reply that answers in a CARD (`{% mafold/html %}`) has an answer just
    /// as much as one that answers in sentences — the lid must not swallow it.
    #[test]
    fn a_card_only_answer_counts_as_an_answer() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Building the chart.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&call("b", "Bash", json!({"command": "ls"})));
        t.push(&result("b", "y"));
        t.push_raw("\n{% mafold/html %}\n<p>hi</p>\n{% /mafold/html %}\n");
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        assert!(md.find("mafold/html").expect("answer card") > close, "{md}");
        assert!(md.find("Building the chart").unwrap() < close, "{md}");
    }

    /// No tools at all → a plain reply, folded into nothing.
    #[test]
    fn a_toolless_turn_is_untouched() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Just answering.".into()));
        t.push(&done());
        assert_eq!(t.finish_folded(), {
            let mut u = Transcript::new();
            u.push(&AgentEvent::Text("Just answering.".into()));
            u.push(&done());
            u.finish()
        });
    }

    /// An unbalanced fence inside the trail is closed INSIDE the lid. Left open
    /// it would put the rest of the card body "in code" for the client's
    /// splitter, and every nested tool card in it would vanish.
    #[test]
    fn an_open_fence_is_healed_inside_the_lid() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Look:\n```rust\nfn main() {}\n".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("and then".into()));
        t.push(&call("b", "Bash", json!({"command": "ls"})));
        t.push(&result("b", "y"));
        t.push(&AgentEvent::Text("Done.".into()));
        let md = t.finish_folded();
        let body = &md[md.find("{% mafold/trace").unwrap()..md.find("{% /mafold/trace %}").unwrap()];
        assert_eq!(body.matches("```").count() % 2, 0, "fence left open inside the lid:\n{body}");
    }

    /// A mid-turn correction is transcript content: it lands where it arrived,
    /// after the work that had already happened.
    #[test]
    fn a_steer_lands_in_time_order() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Starting.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        assert_eq!(t.push(&AgentEvent::Steered("no, the other file".into())), Advance::Immediate);
        t.push(&call("b", "Read", json!({"file_path": "b.rs"})));
        t.push(&result("b", "y"));
        t.push(&AgentEvent::Text("Got it.".into()));
        let md = t.finish();
        let first = md.find("a.rs").expect("first read");
        let steer = md.find("no, the other file").expect("steer");
        let second = md.find("b.rs").expect("second read");
        assert!(first < steer && steer < second, "{md}");
    }

    /// Every paragraph of `md` as a reader gets it, with how many quotes deep
    /// it sits — read by a CommonMark parser, the rules a client's
    /// react-markdown / remark render with.
    fn paragraphs(md: &str) -> Vec<(usize, String)> {
        use pulldown_cmark::{Event, Parser, Tag, TagEnd};
        let (mut out, mut depth, mut open) = (Vec::new(), 0usize, None::<String>);
        for ev in Parser::new(md) {
            match ev {
                Event::Start(Tag::BlockQuote(_)) => depth += 1,
                Event::End(TagEnd::BlockQuote(_)) => depth -= 1,
                Event::Start(Tag::Paragraph) => open = Some(String::new()),
                Event::End(TagEnd::Paragraph) => out.push((depth, open.take().unwrap_or_default())),
                Event::Text(t) | Event::Code(t) => open.iter_mut().for_each(|p| p.push_str(&t)),
                Event::SoftBreak | Event::HardBreak => open.iter_mut().for_each(|p| p.push(' ')),
                _ => {}
            }
        }
        out
    }

    /// 2026-10-11: on every reply that took a steer, the answer's first
    /// paragraph rendered grey, INSIDE the `↩︎ …` seam — the seam ended on a
    /// single newline, and text right after a `> …` line is a lazy
    /// continuation of the quote. The notice line has the same shape; the
    /// compaction line (`_🗜️ …_`, no quote) merged into its neighbours' paragraph
    /// instead. Each of the transcript's own lines, with prose right against it
    /// on both sides, must stay a block of its own and leave the prose out.
    #[test]
    fn prose_next_to_a_seam_notice_or_compaction_line_stays_its_own_paragraph() {
        let marks: [(&str, AgentEvent); 3] = [
            ("↩︎ no, the other file", AgentEvent::Steered("no, the other file".into())),
            ("⚠︎ parked by policy", AgentEvent::Notice("parked by policy".into())),
            (
                "🗜️ Context auto-compacted",
                AgentEvent::Compacted { pre_tokens: Some(90_000), post_tokens: None, summary: None, flagged: vec![] },
            ),
        ];
        for (mark, ev) in marks {
            let mut t = Transcript::new();
            t.push(&AgentEvent::Text("Working on it.".into()));
            t.push(&ev);
            t.push(&AgentEvent::Text("Here is the answer.".into()));
            let md = t.finish();
            let paras = paragraphs(&md);
            let find = |needle: &str| paras.iter().find(|(_, p)| p.contains(needle)).cloned();
            let (answer_depth, answer) = find("Here is the answer.").unwrap_or_else(|| panic!("{md:?}"));
            assert_eq!(answer_depth, 0, "the answer is inside the {mark:?} quote: {md:?} → {paras:?}");
            assert_eq!(answer, "Here is the answer.", "the answer ran into the {mark:?} line: {md:?} → {paras:?}");
            let (_, before) = find("Working on it.").unwrap();
            assert_eq!(before, "Working on it.", "the {mark:?} line ran into the prose before it: {md:?} → {paras:?}");
            let (_, line) = find(mark).unwrap_or_else(|| panic!("{mark:?} missing: {paras:?}"));
            assert!(!line.contains("answer") && !line.contains("Working"), "{mark:?} → {line:?}");
        }
    }

    /// An empty steer says nothing and must not punch a hole in the narration.
    #[test]
    fn an_empty_steer_is_a_no_op() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Working.".into()));
        let before = t.content().to_string();
        assert_eq!(t.push(&AgentEvent::Steered("   ".into())), Advance::Quiet);
        assert_eq!(t.content(), before);
    }

    /// The daemon's text policy (`cardtags::commit_boundary`): hold back from
    /// a `{%` with no `%}` yet.
    fn hold_half_tags(buf: &str) -> usize {
        match buf.rfind("{%") {
            Some(i) if !buf[i..].contains("%}") => i,
            _ => buf.len(),
        }
    }

    /// 2026-11-19: a watcher finished while a 38 KB HTML demo streamed, and its
    /// notice landed mid-`<script>` — the card came up blank. A line of our
    /// own that arrives inside a card the model is still writing goes in right
    /// after the close, in the order the lines came; the card is exactly what
    /// the model wrote.
    #[test]
    fn a_line_that_arrives_mid_card_waits_for_the_close() {
        let mut t = Transcript::with_text_policy(hold_half_tags, verbatim);
        let script = format!("<script>\n{}</script>\n", "go(1);\n".repeat(80));
        let (head, tail) = script.split_at(300);
        t.push(&AgentEvent::Text("Here's the demo.\n\n{% mafold/html %}\n".into()));
        t.push(&AgentEvent::Text(head.into()));
        t.push(&AgentEvent::Notice("a background task finished".into()));
        t.push(&AgentEvent::Steered("make it blue".into()));
        assert!(!t.snapshot().contains("background task"), "nothing drawn inside the card: {}", t.snapshot());
        t.push(&AgentEvent::Text(tail.into()));
        t.push(&AgentEvent::Text("{% /mafold/ht".into()));
        t.flush_text();
        assert!(!t.snapshot().contains("background task"), "a half close tag closes nothing");
        t.push(&AgentEvent::Text("ml %}\n\nAfter the card.".into()));
        t.push(&done());
        let md = t.finish();
        let cards = prose::cards_named(&md, "mafold/html");
        assert_eq!(cards.len(), 1, "{md}");
        assert_eq!(&md[cards[0].body.clone().unwrap()], format!("\n{script}"), "the card's page as written");
        let close = cards[0].span.end;
        let notice = md.find("> ⚠︎ a background task finished").expect("notice");
        let steer = md.find("> ↩︎ make it blue").expect("steer");
        let after = md.find("After the card.").unwrap();
        assert!(close <= notice && notice < steer && steer < after, "{md}");
    }

    /// The same for a fence: a line there would be part of the code.
    #[test]
    fn a_line_that_arrives_mid_fence_waits_for_the_fence() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Run this:\n\n```sh\ncargo test \\\n".into()));
        t.push(&AgentEvent::Notice("a background task finished".into()));
        t.push(&AgentEvent::Text("  -p mafold-transcript\n```\n\nThen look.".into()));
        let md = t.finish();
        let code = &md[md.find("```sh").unwrap()..md.rfind("```").unwrap()];
        assert!(!code.contains("background task"), "{md}");
        let notice = md.find("background task").expect("notice");
        assert!(md.rfind("```").unwrap() < notice && notice < md.find("Then look.").unwrap(), "{md}");
    }

    /// A card the model never closes still gets the line, at the end of the
    /// turn and before the stamp: nothing more is coming to close it.
    #[test]
    fn a_card_that_never_closes_still_gets_the_line() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("{% mafold/html %}\n<p>half".into()));
        t.push(&AgentEvent::Notice("a background task finished".into()));
        t.push(&done());
        let md = t.finish();
        let notice = md.find("background task").expect("notice kept");
        assert!(notice < md.find("{% mafold/result").expect("stamp"), "{md}");
    }

    /// A hosted brain seals after every delta and streams append-only: it gets
    /// the line after the card too, and what it streamed adds up to the reply.
    #[test]
    fn an_append_only_stream_gets_the_line_after_the_card() {
        let mut t = Transcript::new();
        let mut sent = String::new();
        for chunk in ["Here.\n\n{% mafold/html %}\n<p>one</p>\n", "<p>two</p>\n"] {
            t.push(&AgentEvent::Text(chunk.into()));
            t.seal();
            sent.push_str(&t.take_committed());
        }
        t.push(&AgentEvent::Notice("a background task finished".into()));
        sent.push_str(&t.take_committed());
        assert!(!sent.contains("background task"), "{sent}");
        t.push(&AgentEvent::Text("<p>three</p>\n{% /mafold/html %}\n\nThat's all.".into()));
        t.seal();
        sent.push_str(&t.take_committed());
        t.push(&done());
        let md = t.finish();
        sent.push_str(&t.take_committed());
        assert_eq!(sent, md);
        let card = &prose::cards_named(&md, "mafold/html")[0];
        assert_eq!(&md[card.body.clone().unwrap()], "\n<p>one</p>\n<p>two</p>\n<p>three</p>\n");
        assert!(card.span.end <= md.find("background task").unwrap(), "{md}");
    }

    /// THE BUG (2026-09-06): Claude Code reports its usage-limit state after
    /// the final text. Filed as a tool-group item, that notice opened a
    /// tool-less "Details" group behind the answer, `finish_folded` took it for
    /// the last tool group, and the answer went under the lid with the trail.
    /// A notice is a line in time order; the answer stays in the open.
    #[test]
    fn a_notice_after_the_answer_does_not_bury_it() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Looking.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("and".into()));
        t.push(&call("b", "Bash", json!({"command": "ls"})));
        t.push(&result("b", "y"));
        t.push(&AgentEvent::Text("Here is the answer.".into()));
        assert_eq!(
            t.push(&AgentEvent::RateLimited { kind: "seven_day".into(), resets_at: None, status: "rejected".into(), fallback: None }),
            Advance::Immediate
        );
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        let answer = md.find("Here is the answer").expect("answer");
        assert!(answer > close, "answer buried under the lid:\n{md}");
        assert!(!md.contains("summary=\"Details\""), "a notice is not a tool group:\n{md}");
        assert!(md.find("{% mafold/ratelimit").expect("notice") > answer, "notice keeps its time order:\n{md}");
        assert_eq!(md.matches("{% mafold/run ").count(), 2, "{md}");
    }

    /// A notice between two tool groups is a line between two run cards — not
    /// a third card, and not inside either of them.
    #[test]
    fn a_notice_between_groups_is_a_line_not_a_group() {
        let mut t = Transcript::new();
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Compacted { pre_tokens: Some(90_000), post_tokens: None, summary: None, flagged: vec![] });
        t.push(&call("b", "Read", json!({"file_path": "b.rs"})));
        t.push(&result("b", "y"));
        t.push(&AgentEvent::Text("Done.".into()));
        let md = t.finish();
        assert_eq!(md.matches("{% mafold/run ").count(), 2, "{md}");
        assert!(!md.contains("Details"), "{md}");
        let first_close = md.find("{% /mafold/run %}").unwrap();
        let notice = md.find("auto-compacted").expect("notice");
        let second_open = md.rfind("{% mafold/run ").unwrap();
        assert!(first_close < notice && notice < second_open, "{md}");
    }

    /// A turn that ends on tool work AND a notice still has no answer: the
    /// notice must not count as one, or the whole trail folds and the message
    /// is one line saying "usage limit". It folds one group shallower, as it
    /// would without the notice, and the notice follows the visible group.
    #[test]
    fn a_turn_ending_on_tools_and_a_notice_keeps_its_last_group_visible() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Fixing it.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("Now the edit.".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        t.push(&AgentEvent::RateLimited { kind: "five_hour".into(), resets_at: None, status: "rejected".into(), fallback: None });
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        let last = md.find("cargo test").expect("last group");
        assert!(last > close, "last group must stay visible:\n{md}");
        assert!(md.find("{% mafold/ratelimit").expect("notice") > last, "{md}");
        assert!(md.find("Fixing it").expect("early narration") < close, "{md}");
    }

    /// The compaction CARD (a compaction whose summary is known) keeps the
    /// notice line's contract: bookkeeping, never the answer. Mid-turn it goes
    /// under the lid with the rest of the trail; last, it doesn't pull the whole
    /// trail under a lid with nothing left outside it.
    #[test]
    fn a_compaction_card_is_trail_not_answer() {
        let card = || AgentEvent::Compacted {
            pre_tokens: Some(900_000),
            post_tokens: Some(3_000),
            summary: Some("ops asked to fix the bugs".into()),
            flagged: vec![],
        };
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Fixing it.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&card());
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        t.push(&AgentEvent::Text("All green.".into()));
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        assert!(md.find("{% mafold/compact").expect("card") < close, "mid-turn card is trail:\n{md}");
        assert!(md.find("All green.").unwrap() > close, "{md}");

        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Fixing it.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("Now the edit.".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        t.push(&card());
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find("{% /mafold/trace %}").expect("folded");
        assert!(md.find("cargo test").unwrap() > close, "last group must stay visible:\n{md}");
    }

    /// The SAME contract for a driver [`AgentEvent::Notice`] — the newest member
    /// of the notice family, and the one most likely to arrive last (a peer
    /// message parked while the turn was finishing). A new notice kind that
    /// forgets to register its prefix reintroduces the 2026-09-06 bug exactly,
    /// which is what this pins.
    #[test]
    fn a_driver_notice_is_not_mistaken_for_the_answer() {
        let mut t = Transcript::new();
        t.push(&AgentEvent::Text("Looking.".into()));
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Text("And now this.".into()));
        t.push(&call("b", "Bash", json!({"command": "cargo test"})));
        t.push(&result("b", "ok"));
        t.push(&AgentEvent::Notice("`mafold-3e` tried to message this session".into()));
        t.push(&done());
        let md = t.finish_folded();
        assert!(render::is_notice_line("> ⚠︎ anything"), "the prefix must be registered");
        let close = md.find("{% /mafold/trace %}").expect("folded");
        let last = md.find("cargo test").expect("last group");
        assert!(last > close, "the last group stays visible:\n{md}");
        assert!(md.find("mafold-3e").expect("notice") > last, "{md}");
    }

    /// A subagent's work belongs to the call that started it — in that card,
    /// not loose in the timeline where it reads as the main agent's own.
    #[test]
    fn a_subagents_steps_land_in_the_card_of_the_call_that_started_it() {
        let mut t = Transcript::new();
        t.push(&call("t1", "Agent", json!({"subagent_type": "Explore", "description": "find it"})));
        t.push(&AgentEvent::SubagentStep { parent: "t1".into(), text: "· Read note.txt".into() });
        t.push(&AgentEvent::SubagentStep { parent: "t1".into(), text: "· found it".into() });
        // A step whose parent we never saw has nothing to belong to: dropped,
        // never promoted to a loose card.
        t.push(&AgentEvent::SubagentStep { parent: "nope".into(), text: "· orphan".into() });
        t.push(&result("t1", "note.txt says hello"));
        let md = t.finish();
        assert!(md.contains("subagent=\"Explore\""), "{md}");
        assert!(md.contains("Read note.txt"), "{md}");
        assert!(!md.contains("orphan"), "an unattributable step is dropped: {md}");
        let steps = md.find("Read note.txt").unwrap();
        let out = md.find("note.txt says hello").unwrap();
        assert!(steps < out, "steps first, then what it reported: {md}");
    }

    /// The tap hears each event once — an event drawn as a line of its own (a
    /// steer, a notice, a usage limit) included — so a copy fed what it heard
    /// reads exactly as the original. The Mafold Harness loop follows a
    /// running tool that way, to paint its card before the tool returns.
    #[test]
    fn a_copy_fed_what_the_tap_heard_reads_as_the_original() {
        let heard = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut t = Transcript::new();
        let sink = heard.clone();
        t.set_tap(std::sync::Arc::new(move |ev: &AgentEvent| sink.lock().unwrap().push(ev.clone())));
        t.push(&AgentEvent::Text("Looking.".into()));
        let mut copy = t.untapped();
        heard.lock().unwrap().clear();
        let events = [
            call("a", "Bash", json!({"command": "make"})),
            AgentEvent::Notice("the build cache is cold".into()),
            result("a", "ok"),
            AgentEvent::ToolStatus { id: "a".into(), failed: false },
            AgentEvent::Steered("also run the tests".into()),
            AgentEvent::RateLimited { kind: "five_hour".into(), resets_at: None, status: "allowed_warning".into(), fallback: None },
            call("b", "Bash", json!({"command": "make test"})),
        ];
        for ev in &events {
            t.push(ev);
        }
        let heard = std::mem::take(&mut *heard.lock().unwrap());
        assert_eq!(heard.len(), events.len(), "each event heard once: {heard:?}");
        for ev in &heard {
            copy.push(ev);
        }
        assert_eq!(copy.snapshot(), t.snapshot());
        assert_eq!(t.snapshot().matches("the build cache is cold").count(), 1, "{}", t.snapshot());
    }
}

/// The brain card's two shapes (`set_brain`): the live box, and the steps
/// folded over the answer.
#[cfg(test)]
mod brain_tests {
    use super::*;
    use serde_json::json;

    const LIVE: &str = "{% mafold/brain live=true %}";
    const CLOSE: &str = "{% /mafold/brain %}";

    fn brain() -> Transcript {
        let mut t = Transcript::new();
        t.set_brain(true);
        t
    }
    fn call(id: &str, name: &str, input: serde_json::Value) -> AgentEvent {
        AgentEvent::ToolCall { id: id.into(), name: name.into(), input }
    }
    fn result(id: &str, text: &str) -> AgentEvent {
        AgentEvent::ToolResult { id: id.into(), text: text.into() }
    }
    fn done() -> AgentEvent {
        AgentEvent::Done { duration_ms: Some(1.0), cost_usd: None, tokens: Some(10) }
    }
    /// Two groups with a note between them, the way a working turn reads.
    fn work(t: &mut Transcript) {
        t.push(&AgentEvent::Text("Looking at how the sheet is sized.".into()));
        t.push(&call("a", "Read", json!({"file_path": "Sheet.tsx"})));
        t.push(&result("a", "x\ny"));
        t.push(&AgentEvent::Text("It's fixed at 680. Changing it.".into()));
        t.push(&call("b", "Edit", json!({"file_path": "Sheet.tsx", "old_string": "680", "new_string": "min(680, 100vh)"})));
        t.push(&result("b", "ok"));
    }

    #[test]
    fn live_the_whole_trail_is_in_one_box_open_group_and_all() {
        let mut t = brain();
        assert_eq!(t.snapshot(), "", "nothing yet: the driver shows its generating card alone");
        work(&mut t);
        t.push(&call("c", "Bash", json!({"command": "npx vitest run"})));
        let md = t.snapshot();
        assert!(md.trim_start().starts_with(LIVE), "{md}");
        assert!(md.trim_end().ends_with(CLOSE), "{md}");
        assert_eq!(md.matches(LIVE).count(), 1, "{md}");
        for inside in ["Looking at how", "Sheet.tsx", "It's fixed at 680", "npx vitest run"] {
            assert!(md.contains(inside), "{inside} missing:\n{md}");
        }
        // The same events without the box read exactly as before.
        let mut plain = Transcript::new();
        work(&mut plain);
        plain.push(&call("c", "Bash", json!({"command": "npx vitest run"})));
        assert_eq!(render::live_brain_body(&md), Some(plain.snapshot().trim_start_matches('\n')));
    }

    #[test]
    fn the_ask_a_turn_waits_on_stays_under_the_box_until_it_is_answered() {
        let mut t = brain();
        work(&mut t);
        let ask = json!({"questions": [{"question": "Open a PR?", "header": "PR", "multiSelect": false,
            "options": [{"label": "Yes", "description": "now"}, {"label": "No", "description": "later"}]}]});
        t.push(&call("q", "AskUserQuestion", ask));
        let md = t.snapshot();
        let (close, open_ask) = (md.find(CLOSE).expect("box"), md.find("{% mafold/ask").expect("ask"));
        assert!(close < open_ask, "the open ask is under the box:\n{md}");
        assert!(md.trim_end().ends_with("{% /mafold/ask %}"), "{md}");

        t.push(&AgentEvent::AskAnswered("PR: Yes".into()));
        let md = t.snapshot();
        assert!(md.trim_end().ends_with(CLOSE), "answered, it is part of the trail:\n{md}");
        assert!(md.contains("answered=\"PR: Yes\""), "{md}");
    }

    /// Ops 11-13 ("应该是generating在上面的"): the generating row — time,
    /// tokens, Stop — sits over the box, and an ask the turn is parked on
    /// stays under it. Without the brain card the row stays under the reply.
    #[test]
    fn live_the_generating_row_goes_over_the_box() {
        let tag = render::generating_tag(1, 2, 3, 4, 0);
        let mut t = brain();
        assert_eq!(t.live(&tag), tag, "nothing yet: the row alone");
        work(&mut t);
        let ask = json!({"questions": [{"question": "Open a PR?", "header": "PR", "multiSelect": false,
            "options": [{"label": "Yes", "description": "now"}, {"label": "No", "description": "later"}]}]});
        t.push(&call("q", "AskUserQuestion", ask));
        let md = t.live(&tag);
        let row = md.find("{% mafold/generating").expect("row");
        let (open, ask) = (md.find(LIVE).expect("box"), md.find("{% mafold/ask").expect("ask"));
        assert!(row < open && open < ask, "row, box, ask:\n{md}");
        assert_eq!(render::trailing_generating(&md), Some(tag.trim()), "still being written");
        assert_eq!(render::strip_trailing_generating(&md), t.snapshot().trim_start());

        let mut plain = Transcript::new();
        work(&mut plain);
        assert_eq!(plain.live(&tag), format!("{}{tag}", plain.snapshot()));
    }

    /// Ops 11-13 ("steps还是放到顶部比较合适"): the box folds where it stood,
    /// at the top, and the answer comes under it.
    #[test]
    fn finished_the_steps_fold_over_the_answer() {
        let mut t = brain();
        work(&mut t);
        t.push(&AgentEvent::Text("Fixed: the sheet now fits short screens.".into()));
        t.push(&done());
        let md = t.finish_folded();
        assert!(md.starts_with("{% mafold/brain summary=\"Read 1 file, edited 1 file\" steps=\"2\" %}"), "{md}");
        let close = md.find(CLOSE).expect("closed");
        let answer = md.find("Fixed: the sheet now fits").expect("answer");
        let stamp = md.find("{% mafold/result").expect("stamp");
        assert!(close < answer && answer < stamp, "fold, answer, then the stamp:\n{md}");
        assert!(md[close..answer].contains("\n\n"), "the answer is a paragraph of its own:\n{md}");
        for inside in ["Looking at how", "It's fixed at 680", "{% mafold/run"] {
            let at = md.find(inside).unwrap_or_else(|| panic!("{inside} lost:\n{md}"));
            assert!(at < close, "{inside} outside the fold:\n{md}");
        }
        assert!(!md.contains("live=true"), "{md}");
        assert!(!md.contains("mafold/trace"), "{md}");
    }

    #[test]
    fn with_nothing_said_after_the_work_the_fold_is_the_reply() {
        let mut t = brain();
        work(&mut t);
        t.push(&call("s", "Bash", json!({"command": "mafold send c1 \"done, PR is up\""})));
        t.push(&result("s", "sent"));
        assert_eq!(t.push(&AgentEvent::Sent("done, PR is up".into())), Advance::Immediate);
        t.push(&done());
        let md = t.finish_folded();
        assert!(md.starts_with("{% mafold/brain summary="), "the fold is the whole reply:\n{md}");
        let sent = md.find("> ↗︎ done, PR is up").expect("seam");
        assert!(sent < md.find(CLOSE).unwrap(), "its last note is in the fold:\n{md}");
        assert!(md.find("{% mafold/result").unwrap() > md.find(CLOSE).unwrap(), "{md}");
    }

    #[test]
    fn a_lone_group_goes_over_the_answer_as_it_is() {
        let mut t = brain();
        t.push(&call("a", "Bash", json!({"command": "date"})));
        t.push(&result("a", "Thu"));
        t.push(&AgentEvent::Text("It's Thursday.".into()));
        t.push(&done());
        let md = t.finish_folded();
        assert!(md.starts_with("{% mafold/run"), "{md}");
        assert!(!md.contains("mafold/brain"), "one row needs no fold:\n{md}");
        let answer = md.find("It's Thursday.").expect("answer");
        assert!(md.find("{% /mafold/run %}").unwrap() < answer, "{md}");
        assert!(answer < md.find("{% mafold/result").unwrap(), "{md}");
    }

    #[test]
    fn a_turn_with_no_tools_is_its_answer() {
        let mut t = brain();
        t.push(&AgentEvent::Text("Hi! What should I look at?".into()));
        t.flush_text();
        assert!(t.snapshot().contains(LIVE), "live, even words go in the box");
        t.push(&done());
        let md = t.finish_folded();
        assert!(md.starts_with("Hi! What should I look at?") && !md.contains("mafold/brain"), "{md}");
    }

    #[test]
    fn an_answer_that_names_the_result_card_is_still_all_answer() {
        let mut t = brain();
        work(&mut t);
        t.push(&AgentEvent::Text("The `{% mafold/result %}` stamp goes last; I left it alone.".into()));
        t.push(&done());
        let md = t.finish_folded();
        let close = md.find(CLOSE).expect("fold");
        let answer = md.find("The `{% mafold/result %}` stamp goes last; I left it alone.").expect("answer whole");
        assert!(close < answer, "the answer stays whole, under the fold:\n{md}");
    }

    #[test]
    fn a_sent_message_is_a_seam_where_it_went_out() {
        let mut t = brain();
        t.push(&call("a", "Read", json!({"file_path": "a.rs"})));
        t.push(&result("a", "x"));
        t.push(&AgentEvent::Sent("found it".into()));
        t.push(&call("b", "Read", json!({"file_path": "b.rs"})));
        let md = t.snapshot();
        let (a, sent, b) = (md.find("a.rs").unwrap(), md.find("> ↗︎ found it").unwrap(), md.find("b.rs").unwrap());
        assert!(a < sent && sent < b, "{md}");
        assert_eq!(t.push(&AgentEvent::Sent("  ".into())), Advance::Quiet);
        assert!(render::is_notice_line("> ↗︎ found it"), "a seam is not an answer");
    }

    #[test]
    fn a_restart_goes_on_inside_the_box_not_around_it() {
        let mut first = brain();
        work(&mut first);
        let left = first.live(&render::generating_tag(1, 2, 3, 4, 0));
        let mut t = brain();
        t.continue_from(render::strip_trailing_generating(&left));
        t.push(&call("c", "Bash", json!({"command": "npx vitest run"})));
        t.push(&result("c", "14 passed"));
        assert_eq!(t.snapshot().matches("{% mafold/brain").count(), 1, "{}", t.snapshot());
        t.push(&AgentEvent::Text("Done.".into()));
        t.push(&done());
        let md = t.finish_folded();
        assert!(md.starts_with("{% mafold/brain summary="), "{md}");
        assert!(md.contains("{% /mafold/brain %}\n\nDone."), "{md}");
        assert!(md.contains("steps=\"3\""), "the work before the restart counts:\n{md}");
        assert_eq!(md.matches("{% mafold/brain").count(), 1, "{md}");
    }

    #[test]
    fn a_literal_close_in_the_trail_cannot_end_the_box() {
        let mut t = brain();
        t.push(&AgentEvent::Text(format!("The card closes with {CLOSE} like any other.")));
        t.flush_text();
        let md = t.snapshot();
        assert_eq!(md.matches(CLOSE).count(), 1, "{md}");
        assert!(md.trim_end().ends_with(CLOSE), "{md}");
    }
}

