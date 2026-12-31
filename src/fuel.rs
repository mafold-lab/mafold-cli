//! The wallet fuel step (PR 4c, 10-31): an agent on its owner's computer
//! whose fuel is the owner's Mafold wallet (`getBot`'s `fuel` = `wallet`).
//!
//! Such an agent has no login of its own on the machine. Each reply gets ONE
//! key, minted by the api for that reply's draft (`mintReplyKey`): scoped to
//! the models the wallet pays for, dead when the reply is finalized. The key
//! reaches the harness through the turn's env ([`env`]) and nowhere else —
//! not argv, not a log line, not the transcript (`conceal::hide_while_live`).
//! When the harness is done, what the reply charged is read back from the
//! ledger ([`settle`]) and goes on the result card as `RunStats::wallet`.
//!
//! The owner's wallet answers the owner alone ([`gate`]). The api refuses the
//! key for anyone else's message as well; the daemon asks first so a guest's
//! turn never starts a process.
//!
//! Everything here is what the daemon's turn calls (`agent::handle`,
//! `agent::render_loop`), in that order: gate → draft → [`step`] → run →
//! [`before_done`] / [`without_done`]. Kept out of the turn so the billing
//! table drives the very same functions (`mafold dev-wallet-turn`, debug
//! builds: `crate::dev_wallet_turn`).

use std::future::Future;
use std::time::Duration;

use mafold_transcript::{failure, AgentEvent, RunStats};

use crate::client::{Client, KeyFor, ReplyCost, ReplyKey};

/// `getBot`'s `fuel` for an agent the owner's wallet pays for.
pub const WALLET: &str = "wallet";

/// The hand-off to the harness (`Turn.env`), named once: Mafold Harness reads
/// exactly these and refuses a turn without them.
pub const KEY_ENV: &str = "MAFOLD_WALLET_KEY";
pub const BASE_ENV: &str = "MAFOLD_WALLET_BASE";
pub const MODELS_ENV: &str = "MAFOLD_WALLET_MODELS";

/// How often, and for how long, the reply's total is read back after the
/// harness is done. The router settles a call a few seconds after its stream
/// ends at most; twenty seconds of a finished reply still saying «generating»
/// is the ceiling on waiting for that.
pub const POLL_EVERY: Duration = Duration::from_secs(1);
pub const POLL_FOR: Duration = Duration::from_secs(20);

/// Is `fuel` the wallet? Unset is not: an agent from before fuel was stored
/// runs on its computer's own login, as it always did.
pub fn is_wallet(fuel: Option<&str>) -> bool {
    fuel.is_some_and(|f| f.trim().eq_ignore_ascii_case(WALLET))
}

// ── OpenCode Go (ops 10-31) ─────────────────────────────────────────────────
//
// An agent New Agent signed in with OpenCode Go — Mafold Harness — runs on
// the owner's Go plan. Its key is the one the owner pasted in Settings ▸
// Connections, opened on this computer for each reply
// (`connection::open_owner_key`) and handed to the harness through the turn's
// env alone, masked out of everything the turn writes while it holds it. Go
// bills the owner's plan, not the wallet: there is no draft key, no gate on
// who may start a reply, no total to read back.

/// `getBot`'s `fuel` for an agent on its owner's OpenCode Go plan.
pub const GO: &str = "opencode-go";

/// The hand-off of the Go key to Mafold Harness (`Turn.env`).
pub const GO_KEY_ENV: &str = "MAFOLD_GO_KEY";

/// Is `fuel` OpenCode Go?
pub fn is_go(fuel: Option<&str>) -> bool {
    fuel.is_some_and(|f| f.trim().eq_ignore_ascii_case(GO))
}

// ── Claude Code (ops 11-13) ─────────────────────────────────────────────────
//
// Mafold Harness signed in with Claude Code runs each model step on the real
// `claude` here, on its owner's Claude Code login (`harness::claude_fuel`).
// Like Go it bills the owner's own plan; unlike Go there is no key to open:
// the login is this computer's, a seat picked the way a Claude Code agent's
// is (`accounts::choose`). The turn only has to be told, which [`FUEL_ENV`]
// does.

/// `getBot`'s `fuel` for an agent signed in with Claude Code — a Claude Code
/// agent's, and a Mafold Harness agent's on Claude Code.
pub const CLAUDE: &str = "claude";

/// Tells a Mafold Harness turn its fuel (`Turn.env`), where the wallet's and
/// Go's keys say it by being there.
pub const FUEL_ENV: &str = "MAFOLD_FUEL";

/// Is `fuel` Claude Code?
pub fn is_claude(fuel: Option<&str>) -> bool {
    fuel.is_some_and(|f| f.trim().eq_ignore_ascii_case(CLAUDE))
}

/// Does this turn's env say it runs on Claude Code?
pub fn claude_in(env: &[(String, String)]) -> bool {
    is_claude(env.iter().rev().find(|(k, _)| k == FUEL_ENV).map(|(_, v)| v.as_str()))
}

// ── Codex (ops 11-23) ───────────────────────────────────────────────────────
//
// Mafold Harness signed in with Codex runs each model step on the Codex
// Responses API, on its owner's ChatGPT plan (`harness::codex_fuel`): the
// login they picked — this computer's own Codex login, or their Codex
// connection — and that one alone. Like Go there is a credential to open per reply and hand over in the
// env alone; like Claude Code it is a login, renewed where it lives.

/// `getBot`'s `fuel` for an agent signed in with Codex — a Codex agent's, and
/// a Mafold Harness agent's on Codex.
pub const CODEX: &str = "codex";

/// Is `fuel` Codex?
pub fn is_codex(fuel: Option<&str>) -> bool {
    fuel.is_some_and(|f| f.trim().eq_ignore_ascii_case(CODEX))
}

/// Does this turn's env say it runs on Codex?
pub fn codex_in(env: &[(String, String)]) -> bool {
    is_codex(env.iter().rev().find(|(k, _)| k == FUEL_ENV).map(|(_, v)| v.as_str()))
}

/// The turn's Codex step, for Mafold Harness on Codex: the owner's Codex login
/// joins `env`, and the guard that masks it comes back for the turn to hold.
/// `from`: which login they picked (`getBot`'s `fuel_from`). `Err` is the
/// turn's error, in the words the reply ends with.
pub async fn codex_step(
    base: &str,
    owner: Option<&str>,
    from: Option<&str>,
    env: &mut Vec<(String, String)>,
) -> Result<crate::conceal::LiveSecret, String> {
    use crate::harness::codex_fuel::Pick;
    let pick = Pick::of(from);
    // This computer's own login needs no owner to open it.
    let owner = match owner.map(crate::agent::norm_user).filter(|o| !o.is_empty()) {
        Some(owner) => owner,
        None if pick == Pick::Local => String::new(),
        None => {
            return Err("This agent runs on its owner's Codex login, and this computer can't tell who its owner is, \
                        so it starts no replies."
                .into())
        }
    };
    let (source, auth) = crate::harness::codex_fuel::open(base, &owner, pick).await?;
    let masked = crate::conceal::hide_while_live(&auth.access_token);
    env.push((FUEL_ENV.to_string(), CODEX.to_string()));
    env.extend(source.env(&auth));
    match source {
        crate::harness::codex_fuel::Source::Connection { .. } => println!("🔑 Codex: @{owner}'s connection is open for this reply"),
        crate::harness::codex_fuel::Source::Local { .. } => println!("🔑 Codex: this computer's Codex login runs this reply"),
    }
    Ok(masked)
}

/// The turn's Go step, for an agent on OpenCode Go: the owner's key joins
/// `env`, and the guard that masks it comes back for the turn to hold. `Err`
/// is the turn's error, in the words the reply ends with.
pub async fn go_step(
    base: &str,
    owner: Option<&str>,
    env: &mut Vec<(String, String)>,
) -> Result<crate::conceal::LiveSecret, String> {
    let Some(owner) = owner.map(crate::agent::norm_user).filter(|o| !o.is_empty()) else {
        return Err("This agent runs on its owner's OpenCode Go plan, and this computer can't tell who its owner \
                    is, so it starts no replies."
            .into());
    };
    let key = crate::connection::open_owner_key(base, &owner, GO).await.map_err(|issue| go_issue(&owner, issue))?;
    let masked = crate::conceal::hide_while_live(&key);
    env.push((GO_KEY_ENV.to_string(), key));
    println!("🔑 OpenCode Go: @{owner}'s key is open for this reply");
    Ok(masked)
}

/// What a reply ends with when its Go key couldn't be opened here.
pub fn go_issue(owner: &str, issue: crate::connection::OwnerKeyIssue) -> String {
    use crate::connection::OwnerKeyIssue as I;
    match issue {
        I::None => "No OpenCode Go key yet: add yours in Settings ▸ Connections ▸ OpenCode Go, then send this again.".into(),
        I::NotHere => format!(
            "This agent runs on @{owner}'s OpenCode Go key, which opens only on a computer where @{owner} is signed \
             in to Mafold, and @{owner} isn't signed in on this one."
        ),
        I::NoVaultKey => "Your OpenCode Go key is in your Connections, but this computer hasn't been handed the key \
                          that opens them yet. Open Settings ▸ Connections on a device that already has it (the web, \
                          or your phone) and it passes the key to this computer by itself, then send this again."
            .into(),
        I::Failed(why) => format!("Couldn't open your OpenCode Go key on this computer: {why}"),
    }
}

// ── Your own model key (ops 11-23) ──────────────────────────────────────────
//
// Mafold Harness signed in with its owner's own model key — Sign in with ▸
// API key or ▸ Connections, the two Pays with offers on Mafold Cloud (ops
// 11-23 「这里的Sign in with 也要Mafold Cloud的同款选项 用apikey / connections」).
// For each reply its owner starts the api says which (`openModelKey`): a
// typed key comes back from the agent's sealed secrets; a key in Connections
// is opened here, on the owner's own computer, by its name, the way Go's is.
// Either reaches the harness through the turn's env alone, masked while the
// turn holds it. It bills the owner's key — no draft key, no total to read
// back — but like the wallet only the owner's own message spends it
// ([`gate`]).

/// `getBot`'s `fuel` for an agent on its owner's own model key.
pub const KEY: &str = "key";

/// The hand-off of the owner's own key to Mafold Harness (`Turn.env`): the
/// key, its format (`anthropic` / `openai`) and its Base URL.
pub const OWN_KEY_ENV: &str = "MAFOLD_OWN_KEY";
pub const OWN_KEY_FORMAT_ENV: &str = "MAFOLD_OWN_KEY_FORMAT";
pub const OWN_KEY_BASE_ENV: &str = "MAFOLD_OWN_KEY_BASE";

/// Is `fuel` the owner's own key?
pub fn is_key(fuel: Option<&str>) -> bool {
    fuel.is_some_and(|f| f.trim().eq_ignore_ascii_case(KEY))
}

/// The turn's key step, for an agent on its owner's own key, once what it is
/// `turn` for exists: the key, its format and Base URL join `env`, and the guard that
/// masks the key comes back for the turn to hold. `Err` is the turn's error,
/// in the server's words when it refused (flag / fuel / owner-only).
pub async fn key_step(
    client: &Client,
    owner: Option<&str>,
    turn: KeyFor<'_>,
    env: &mut Vec<(String, String)>,
) -> Result<crate::conceal::LiveSecret, String> {
    let opened = client.open_model_key(turn).await.map_err(|e| format!("{e:#}"))?;
    let key = match (opened.api_key.as_deref().map(str::trim).filter(|k| !k.is_empty()), opened.connection.as_deref()) {
        (Some(k), _) => k.to_string(),
        (None, Some(name)) => {
            let Some(owner) = owner.map(crate::agent::norm_user).filter(|o| !o.is_empty()) else {
                return Err("This agent runs on its owner's own key, and this computer can't tell who its owner is, \
                            so it starts no replies."
                    .into());
            };
            crate::connection::open_owner_key_named(&client.base, &owner, name).await.map_err(|issue| key_issue(&owner, name, issue))?
        }
        (None, None) => return Err("openModelKey answered without a key".into()),
    };
    let masked = crate::conceal::hide_while_live(&key);
    println!("🔑 own key: {turn} has its {} key", opened.format);
    env.push((OWN_KEY_FORMAT_ENV.to_string(), opened.format));
    env.push((OWN_KEY_BASE_ENV.to_string(), opened.base_url.trim_end_matches('/').to_string()));
    env.push((OWN_KEY_ENV.to_string(), key));
    Ok(masked)
}

/// What a reply ends with when the key in the connection `name` couldn't be
/// opened here.
pub fn key_issue(owner: &str, name: &str, issue: crate::connection::OwnerKeyIssue) -> String {
    use crate::connection::OwnerKeyIssue as I;
    match issue {
        I::None => format!(
            "`{name}` isn't in your Connections any more. Add the key again in Settings ▸ Connections, or give this \
             agent another key, then send this again."
        ),
        I::NotHere => format!(
            "This agent runs on the key in @{owner}'s Connections, which opens only on a computer where @{owner} is \
             signed in to Mafold, and @{owner} isn't signed in on this one."
        ),
        I::NoVaultKey => format!(
            "`{name}` is in your Connections, but this computer hasn't been handed the key that opens them yet. Open \
             Settings ▸ Connections on a device that already has it (the web, or your phone) and it passes the key \
             to this computer by itself, then send this again."
        ),
        I::Failed(why) => format!("Couldn't open `{name}` from your Connections on this computer: {why}"),
    }
}

/// Whose money a reply spends, for [`gate`]'s words: the owner's wallet,
/// or the owner's own model key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pays {
    Wallet,
    OwnKey,
}

impl Pays {
    /// What a reply runs on, as a sentence names it.
    fn what(self) -> &'static str {
        match self {
            Pays::Wallet => "wallet",
            Pays::OwnKey => "own model key",
        }
    }
}

/// May this turn start a reply on what the owner pays with? Only a message the
/// owner sent, or one of the owner's own agents passing on a chain only the
/// owner started (`relayed_for`: the lead of a team round the owner's message
/// opened, @-ing the next — ops 12-04; the api holds the chain to that,
/// `Store::started_by`): not a guest's, not someone else's relayed by a bot,
/// not another owner's agent carrying the owner's words, and not a turn nobody's
/// message started (an introduction, a background-task update, words queued
/// behind a running reply whose message wasn't recorded — [`Queued`]) — the
/// api hands over a key only for a draft whose trigger the owner started, or
/// for a turn the agent's own plugins started: that is the owner's code asking
/// (ops 12-23 «plugin搞这么多限制干什么 都去掉»), and counts as `triggered`.
/// `Err` is the refusal, worded for the error card.
pub fn gate(pays: Pays, owner: Option<&str>, sender: &str, relayed_for: Option<&str>, triggered: bool) -> Result<(), String> {
    let norm = crate::agent::norm_user;
    let what = pays.what();
    let Some(owner) = owner.map(norm).filter(|o| !o.is_empty()) else {
        return Err(format!(
            "wallet_owner_only: This agent runs on its owner's {what}, and this computer can't tell who \
             its owner is, so it starts no replies."
        ));
    };
    let relayed_other = relayed_for.is_some_and(|p| norm(p) != owner);
    let owners_agent = norm(sender).split_once(':').is_some_and(|(o, _)| o == owner);
    let handed_on = owners_agent && relayed_for.is_some_and(|p| norm(p) == owner);
    if (norm(sender) != owner && !handed_on) || relayed_other {
        return Err(match pays {
            Pays::Wallet => failure::wallet_owner_only(&owner),
            Pays::OwnKey => failure::key_owner_only(&owner),
        });
    }
    if !triggered {
        // The owner's own turn, but no message of theirs to answer. Their
        // card, not a guest's: in words that say what to do about it.
        return Err(format!(
            "This agent runs on @{owner}'s {what}, which pays only for a reply to a message @{owner} sent it. \
             This one had no message of its own (one sent while it was busy, or a background update) — send it \
             as a new message."
        ));
    }
    Ok(())
}

/// The turn's env for a wallet reply: the key, the router base and the models
/// it may call, comma-separated.
pub fn env(key: &ReplyKey) -> Vec<(String, String)> {
    vec![
        (KEY_ENV.to_string(), key.key.clone()),
        (BASE_ENV.to_string(), key.base_url.trim_end_matches('/').to_string()),
        (MODELS_ENV.to_string(), key.models.join(",")),
    ]
}

/// A minted reply: its env, and the guard that keeps the key masked out of
/// everything the turn writes for as long as the turn holds it.
pub struct Fuel {
    /// The draft the key is for — the one the reply's total is read for,
    /// wherever a steer moves the reply afterwards.
    pub draft: String,
    pub env: Vec<(String, String)>,
    _masked: crate::conceal::LiveSecret,
}

/// Mint `draft`'s key. `Err` is the turn's error, in the server's words when
/// it refused (grant / cap / owner-only / flag) — the error card reads them.
/// A reply picked up after a restart mints again: the api answers the same
/// draft with the same live key.
pub async fn mint(client: &Client, draft: &str) -> Result<Fuel, String> {
    let key = client.mint_reply_key(KeyFor::Draft(draft)).await.map_err(|e| format!("{e:#}"))?;
    let masked = crate::conceal::hide_while_live(&key.key);
    println!(
        "🔑 wallet: reply {draft} has its key ({} model(s), until {})",
        key.models.len(),
        key.expires_at
    );
    Ok(Fuel { draft: draft.to_string(), env: env(&key), _masked: masked })
}

/// The turn's fuel step, as `agent::handle` takes it once the draft exists.
/// Off the wallet nothing happens: no call, `env` as it was. On it, `draft`'s
/// key is minted and its three variables join `env` — the env every attempt
/// of the turn is built from — or the refusal comes back as the turn's error.
pub async fn step(client: &Client, wallet: bool, draft: &str, env: &mut Vec<(String, String)>) -> Result<Option<Fuel>, String> {
    if !wallet {
        return Ok(None);
    }
    let fuel = mint(client, draft).await?;
    env.extend(fuel.env.iter().cloned());
    Ok(Some(fuel))
}

/// [`step`] for a turn that opens no draft of its own — a team's deciding one
/// (`crate::team`), or one the agent's own plugins started
/// (`agent::plugin_wake`): the api gives its key an id of its own — billed and
/// counted as a reply of its own.
pub async fn held_step(client: &Client, wallet: bool, turn: KeyFor<'_>, turn_env: &mut Vec<(String, String)>) -> Result<Option<Fuel>, String> {
    if !wallet {
        return Ok(None);
    }
    let key = client.mint_reply_key(turn).await.map_err(|e| format!("{e:#}"))?;
    let masked = crate::conceal::hide_while_live(&key.key);
    println!("🔑 wallet: {turn} has its key ({} model(s), until {})", key.models.len(), key.expires_at);
    let fuel = Fuel { draft: turn.id().to_string(), env: env(&key), _masked: masked };
    turn_env.extend(fuel.env.iter().cloned());
    Ok(Some(fuel))
}

/// Read the reply's total until nothing of it is in flight, at most `limit`:
/// a call's settle can land after its stream ended. What comes back is the
/// stats patch for the result card — the last answer's totals, marked partial
/// when something was still unsettled (or no answer came at all).
pub async fn settle<F, Fut>(mut fetch: F, every: Duration, limit: Duration) -> RunStats
where
    F: FnMut() -> Fut,
    Fut: Future<Output = anyhow::Result<ReplyCost>>,
{
    let started = tokio::time::Instant::now();
    let mut last: Option<ReplyCost> = None;
    let mut failed: Option<String> = None;
    loop {
        match fetch().await {
            Ok(cost) if cost.in_flight == 0 => {
                return RunStats { wallet: Some(cost.totals), ..Default::default() };
            }
            Ok(cost) => last = Some(cost),
            Err(e) => failed = Some(format!("{e:#}")),
        }
        if started.elapsed() + every > limit {
            break;
        }
        tokio::time::sleep(every).await;
    }
    match (&last, &failed) {
        (Some(c), _) => println!("⏳ wallet: {} call(s) still settling after {limit:?} — the card says so", c.in_flight),
        (None, Some(e)) => eprintln!("wallet: the reply's total couldn't be read ({e}) — the card says it's settling"),
        (None, None) => {}
    }
    RunStats {
        wallet: Some(last.map(|c| c.totals).unwrap_or_default()),
        wallet_partial: Some(true),
        ..Default::default()
    }
}

/// [`settle`] against the api, for `draft`.
pub async fn settled(client: &Client, draft: &str) -> RunStats {
    settle(|| client.reply_cost(draft), POLL_EVERY, POLL_FOR).await
}

/// Did the reply spend anything, or might it have? A turn that ended without
/// its own result card (stopped, failed) gets one only then — the owner's
/// money moved, and this is the only place the reply says how much.
pub fn spent(patch: &RunStats) -> bool {
    patch.wallet_partial == Some(true) || patch.wallet.as_ref().is_some_and(|w| w.iter().any(|c| c.charged != 0))
}

/// What a wallet reply's renderer pushes just before the harness's `Done`,
/// which stamps the result card: the ledger's total for `draft`, read once
/// the harness is done and until nothing of the reply is in flight — so a
/// call that settles after its stream ended is in the figure.
pub async fn before_done(client: &Client, draft: &str) -> AgentEvent {
    AgentEvent::Stats(settled(client, draft).await)
}

/// What a wallet reply's renderer pushes when the harness's stream closed
/// without a `Done` (stopped, failed): nothing when the reply spent nothing,
/// else the ledger's total and a `Done` — the result card that says how much
/// of the owner's money moved, which such a turn would otherwise not have.
pub async fn without_done(client: &Client, draft: &str) -> Vec<AgentEvent> {
    let patch = settled(client, draft).await;
    if !spent(&patch) {
        return Vec::new();
    }
    vec![AgentEvent::Stats(patch), AgentEvent::Done { duration_ms: None, cost_usd: None, tokens: None }]
}

/// The owner's messages queued behind a running wallet reply, by surface —
/// what its follow-up round opens its draft on.
///
/// OpenCode can't be steered, so the owner's words sent mid-reply wait in its
/// mailbox and come back as the follow-up round — and so do words a steerable
/// harness took but never got to (no tool call after they landed: a reply
/// that ends on its answer, 11-28). That round needs a trigger
/// of its own: the api mints a key only for a draft whose trigger the owner
/// sent ([`gate`]), and opening it on the FIRST round's trigger was worse —
/// `botCreateDraft` hands back the open draft for the same (bot, trigger), so
/// while round 1's finalize was still in the outbox the follow-up wrote into
/// round 1's bubble, got round 1's key (which that finalize then revokes
/// mid-reply) and counted round 1's charges on its own card too.
///
/// The latest message per surface wins (the follow-up answers everything
/// queued, and opens on the newest), and each is taken once. A surface is a
/// thread, else a channel's timeline (`steer::on_surface`). With nothing
/// recorded the follow-up has no trigger, and [`gate`] refuses it in words.
#[derive(Default)]
pub struct Queued(std::sync::Mutex<std::collections::HashMap<Surface, String>>);

/// (conversation, channel, thread): where a reply runs.
type Surface = (String, Option<String>, Option<String>);

impl Queued {
    fn key(chat: &str, channel: Option<&str>, thread: Option<&str>) -> Surface {
        // A thread is its own surface: its channel adds nothing.
        let channel = if thread.is_some() { None } else { channel.map(str::to_string) };
        (chat.to_string(), channel, thread.map(str::to_string))
    }

    /// `message` was queued behind the running reply on this surface.
    pub fn remember(&self, chat: &str, channel: Option<&str>, thread: Option<&str>, message: &str) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).insert(Self::key(chat, channel, thread), message.to_string());
    }

    /// The message this surface's follow-up round opens on, if any — once.
    pub fn take(&self, chat: &str, channel: Option<&str>, thread: Option<&str>) -> Option<String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).remove(&Self::key(chat, channel, thread))
    }
}

/// This daemon's [`Queued`].
pub fn queued() -> &'static Queued {
    static ONE: std::sync::OnceLock<Queued> = std::sync::OnceLock::new();
    ONE.get_or_init(Queued::default)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mafold_transcript::WalletCharge;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A wallet reply's follow-up round opens on the owner's own message that
    /// was queued behind it — its newest one there, since the follow-up
    /// answers everything queued — and on nothing else: not a message queued
    /// on another surface, not one an earlier follow-up already opened on.
    #[test]
    fn a_follow_up_opens_on_the_latest_message_queued_on_its_surface_once() {
        let q = Queued::default();
        q.remember("c1", None, None, "m1");
        q.remember("c1", None, None, "m2");
        q.remember("c1", Some("ch-1"), None, "m3");
        q.remember("c1", Some("ch-1"), Some("root-1"), "m4");
        q.remember("c2", None, None, "m5");
        assert_eq!(q.take("c1", None, None).as_deref(), Some("m2"), "the latest wins");
        assert_eq!(q.take("c1", None, None), None, "taken once");
        assert_eq!(q.take("c1", Some("ch-1"), Some("root-1")).as_deref(), Some("m4"));
        assert_eq!(q.take("c1", Some("ch-1"), None).as_deref(), Some("m3"), "a channel and a thread in it are two surfaces");
        assert_eq!(q.take("c2", Some("ch-1"), None), None, "nothing queued there");
        assert_eq!(q.take("c2", None, None).as_deref(), Some("m5"));
        // A thread is its own surface whatever channel names it.
        q.remember("c1", Some("ch-1"), Some("root-2"), "m6");
        assert_eq!(q.take("c1", None, Some("root-2")).as_deref(), Some("m6"));
    }

    #[test]
    fn only_wallet_is_the_wallet() {
        assert!(is_wallet(Some("wallet")) && is_wallet(Some(" Wallet ")));
        for other in [None, Some(""), Some("claude"), Some("opencode-go")] {
            assert!(!is_wallet(other), "{other:?}");
        }
    }

    #[test]
    fn only_claude_is_claude_and_the_turn_env_says_it() {
        assert!(is_claude(Some("claude")) && is_claude(Some(" Claude ")));
        for other in [None, Some(""), Some("wallet"), Some("opencode-go"), Some("claude-code")] {
            assert!(!is_claude(other), "{other:?}");
        }
        let env = |v: &str| vec![("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), "/x".to_string()), (FUEL_ENV.to_string(), v.to_string())];
        assert!(claude_in(&env("claude")));
        assert!(!claude_in(&env("wallet")));
        assert!(!claude_in(&[]));
    }

    #[test]
    fn only_codex_is_codex_and_the_turn_env_says_it() {
        assert!(is_codex(Some("codex")) && is_codex(Some(" Codex ")));
        for other in [None, Some(""), Some("wallet"), Some("claude"), Some("codex-oauth")] {
            assert!(!is_codex(other), "{other:?}");
        }
        let env = |v: &str| vec![(FUEL_ENV.to_string(), v.to_string())];
        assert!(codex_in(&env("codex")) && !claude_in(&env("codex")));
        assert!(!codex_in(&env("claude")));
        assert!(!codex_in(&[]));
    }

    #[test]
    fn only_opencode_go_is_go() {
        assert!(is_go(Some("opencode-go")) && is_go(Some(" OpenCode-Go ")));
        for other in [None, Some(""), Some("wallet"), Some("claude"), Some("opencode")] {
            assert!(!is_go(other), "{other:?}");
        }
    }

    /// Each way a Go key can't be opened says what to do about it — the
    /// missing key names where to add it, a machine without the vault key
    /// says how it gets one — and none of them prints a key.
    #[test]
    fn a_go_key_that_cant_be_opened_says_what_to_do() {
        use crate::connection::OwnerKeyIssue as I;
        assert!(go_issue("ops", I::None).contains("Settings ▸ Connections ▸ OpenCode Go"));
        assert!(go_issue("ops", I::NotHere).contains("@ops isn't signed in on this one"));
        assert!(go_issue("ops", I::NoVaultKey).contains("passes the key to this computer by itself"));
        assert!(go_issue("ops", I::Failed("boom".into())).ends_with("boom"));
    }

    /// Who starts a reply on the owner's wallet: the owner, with a message of
    /// their own — and nobody else, whichever road they came by.
    #[test]
    fn only_the_owners_own_message_starts_a_wallet_reply() {
        let owner = Some("ops");
        assert_eq!(gate(Pays::Wallet, owner, "ops", None, true), Ok(()));
        assert_eq!(gate(Pays::Wallet, owner, "@OPS ", Some("ops"), true), Ok(()), "relayed for the owner, by the owner");
        let refused = failure::wallet_owner_only("ops");
        assert_eq!(
            refused,
            "wallet_owner_only: This agent runs on @ops's wallet. Only @ops can start its replies."
        );
        // A guest, whitelisted or not, and the owner's own bot speaking for nobody known.
        for sender in ["alice", "ops:helper", ""] {
            assert_eq!(gate(Pays::Wallet, owner, sender, None, true), Err(refused.clone()), "{sender:?}");
        }
        // The owner's own agent handing on the owner's round (a team's lead) is
        // the owner asking; carrying anyone else, or from another owner, isn't.
        assert_eq!(gate(Pays::Wallet, owner, "ops:lead", Some("ops"), true), Ok(()));
        assert_eq!(gate(Pays::Wallet, owner, "ops:lead", Some("alice"), true), Err(refused.clone()));
        assert_eq!(gate(Pays::Wallet, owner, "ops:lead", Some(""), true), Err(refused.clone()));
        assert_eq!(gate(Pays::Wallet, owner, "zed:lead", Some("ops"), true), Err(refused.clone()));
        assert_eq!(gate(Pays::Wallet, owner, "opsx:lead", Some("ops"), true), Err(refused.clone()));
        // A bot relaying someone else, or nobody in particular, to the owner.
        assert_eq!(gate(Pays::Wallet, owner, "ops", Some("alice"), true), Err(refused.clone()));
        assert_eq!(gate(Pays::Wallet, owner, "ops", Some(""), true), Err(refused.clone()));
        // No trigger: a guest's still reads as a guest's…
        assert_eq!(gate(Pays::Wallet, owner, "alice", None, false), Err(refused.clone()));
        // …the owner's says what happened, and is no guest's card.
        let none = gate(Pays::Wallet, owner, "ops", None, false).unwrap_err();
        assert!(none.contains("@ops's wallet") && none.contains("send it as a new message"), "{none}");
        assert_eq!(failure::classify(&none).kind, failure::FailureKind::Unknown, "the owner reads it whole");
        assert_eq!(failure::classify(&refused).kind, failure::FailureKind::OwnerOnly);
        // An ownerless bot can't be on anyone's wallet.
        assert!(gate(Pays::Wallet, None, "ops", None, true).is_err());
    }

    #[test]
    fn only_key_is_your_own_key() {
        assert!(is_key(Some("key")) && is_key(Some(" Key ")));
        for other in [None, Some(""), Some("wallet"), Some("opencode-go"), Some("keys")] {
            assert!(!is_key(other), "{other:?}");
        }
    }

    /// Your own key answers its owner alone, as the wallet does — in words
    /// that name the key, read back as the same owner-only card.
    #[test]
    fn only_the_owners_own_message_starts_a_reply_on_their_own_key() {
        let owner = Some("ops");
        assert_eq!(gate(Pays::OwnKey, owner, "ops", None, true), Ok(()));
        let refused = gate(Pays::OwnKey, owner, "alice", None, true).unwrap_err();
        assert_eq!(refused, failure::key_owner_only("ops"));
        assert_eq!(failure::classify(&refused).kind, failure::FailureKind::OwnerOnly);
        let none = gate(Pays::OwnKey, owner, "ops", None, false).unwrap_err();
        assert!(none.contains("@ops's own model key") && none.contains("send it as a new message"), "{none}");
        assert_eq!(gate(Pays::Wallet, owner, "alice", None, true), Err(failure::wallet_owner_only("ops")), "the wallet's words stay its own");
    }

    /// A Connections key that can't be opened here says what to do, by its name.
    #[test]
    fn a_connections_key_that_cant_be_opened_says_what_to_do() {
        use crate::connection::OwnerKeyIssue as I;
        assert!(key_issue("ops", "work", I::None).contains("`work` isn't in your Connections"));
        assert!(key_issue("ops", "work", I::NotHere).contains("@ops isn't signed in on this one"));
        assert!(key_issue("ops", "work", I::NoVaultKey).contains("passes the key to this computer by itself"));
        assert!(key_issue("ops", "work", I::Failed("boom".into())).ends_with("boom"));
    }

    #[test]
    fn the_hand_off_is_three_variables_and_the_key_is_never_debug_printed() {
        let key = ReplyKey {
            key: "mk_secret_value_000000000001".into(),
            expires_at: 1_793_400_000,
            models: vec!["deepseek-v4-flash".into(), "deepseek-v4-pro".into()],
            base_url: "https://api.mafold.ai/v1/".into(),
        };
        assert_eq!(
            env(&key),
            vec![
                (KEY_ENV.into(), "mk_secret_value_000000000001".into()),
                (BASE_ENV.into(), "https://api.mafold.ai/v1".into()),
                (MODELS_ENV.into(), "deepseek-v4-flash,deepseek-v4-pro".into()),
            ]
        );
        let shown = format!("{key:?}");
        assert!(!shown.contains("mk_secret") && shown.contains("<redacted>"), "{shown}");
    }

    fn cost(charged: i64, in_flight: u64) -> ReplyCost {
        ReplyCost {
            totals: vec![WalletCharge { currency: "deepseek-v4-flash".into(), charged }],
            calls: 2,
            in_flight,
        }
    }

    /// The total is read until nothing is in flight, and that answer is the
    /// card's — not partial.
    #[tokio::test(start_paused = true)]
    async fn the_total_is_read_until_nothing_is_in_flight() {
        let calls = AtomicUsize::new(0);
        let answers = [cost(700, 1), cost(1234, 1), cost(1500, 0)];
        let got = settle(
            || {
                let n = calls.fetch_add(1, Ordering::SeqCst);
                let a = answers[n.min(2)].clone();
                async move { Ok(a) }
            },
            POLL_EVERY,
            POLL_FOR,
        )
        .await;
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert_eq!(got.wallet, Some(cost(1500, 0).totals));
        assert_eq!(got.wallet_partial, None);
        assert!(spent(&got));
    }

    /// Still settling when the time is up: what had settled, marked partial.
    /// No answer at all: nothing known, still marked — never a silent zero.
    #[tokio::test(start_paused = true)]
    async fn a_total_still_settling_at_the_limit_is_marked_partial() {
        let calls = AtomicUsize::new(0);
        let t0 = tokio::time::Instant::now();
        let got = settle(
            || {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(cost(800, 1)) }
            },
            POLL_EVERY,
            POLL_FOR,
        )
        .await;
        assert_eq!(got.wallet, Some(cost(800, 1).totals));
        assert_eq!(got.wallet_partial, Some(true));
        assert!(t0.elapsed() <= POLL_FOR, "{:?}", t0.elapsed());
        assert!(calls.load(Ordering::SeqCst) >= 20, "polled every second: {}", calls.load(Ordering::SeqCst));

        let got = settle(|| async { Err(anyhow::anyhow!("getReplyCost failed: connect failed")) }, POLL_EVERY, POLL_FOR).await;
        assert_eq!(got.wallet, Some(vec![]));
        assert_eq!(got.wallet_partial, Some(true));
        assert!(spent(&got), "unknown is not «nothing spent»");
    }

    /// A stand-in api: answers every request with `(status, body)` and keeps
    /// what it was asked (request line + body).
    async fn api(status: &'static str, body: &'static str) -> (Client, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = vec![0u8; 16384];
                let n = s.read(&mut buf).await.unwrap_or(0);
                log.lock().unwrap().push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let resp = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        (Client::new(base, "mb_bot_token_for_tests_0001".into()), seen)
    }

    /// Off the wallet, the step is nothing at all: no call, the turn's env
    /// as the seat left it.
    #[tokio::test]
    async fn off_the_wallet_the_turn_env_is_untouched_and_nothing_is_minted() {
        let (client, seen) = api("200 OK", r#"{"ok":true,"result":{}}"#).await;
        let mut env = vec![("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), "/x".to_string())];
        let got = step(&client, false, "d-1", &mut env).await;
        assert!(matches!(got, Ok(None)));
        assert_eq!(env, vec![("CLAUDE_SECURESTORAGE_CONFIG_DIR".to_string(), "/x".to_string())]);
        assert!(seen.lock().unwrap().is_empty(), "no call");
    }

    /// On it, the draft's key is asked for with the bot token, and the turn's
    /// env carries it — masked out of the turn's writes while it's held.
    #[tokio::test]
    async fn on_the_wallet_the_drafts_key_joins_the_turn_env() {
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"key":"mk_reply_key_value_0000000042","expires_at":1793400000,"models":["deepseek-v4-flash"],"base_url":"https://api.mafold.ai/v1"}}"#,
        )
        .await;
        let mut env = Vec::new();
        let fuel = step(&client, true, "d-42", &mut env).await.unwrap().expect("minted");
        assert_eq!(fuel.draft, "d-42");
        assert_eq!(
            env,
            vec![
                (KEY_ENV.to_string(), "mk_reply_key_value_0000000042".to_string()),
                (BASE_ENV.to_string(), "https://api.mafold.ai/v1".to_string()),
                (MODELS_ENV.to_string(), "deepseek-v4-flash".to_string()),
            ]
        );
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /api/mintReplyKey"), "{req}");
        assert!(req.to_lowercase().contains("authorization: bearer mb_bot_token_for_tests_0001"), "{req}");
        assert!(req.contains(r#""message_id":"d-42""#), "{req}");
        let mut body = serde_json::json!({"content": "MAFOLD_WALLET_KEY=mk_reply_key_value_0000000042"});
        assert_eq!(crate::conceal::scrub_outgoing("botEditDraft", &mut body, "mb_x"), 1);
        drop(fuel);
    }

    /// A team's deciding turn has no draft: its key is asked for the message
    /// it decides about, marked `decide`, and joins the turn's env the same way.
    #[tokio::test]
    async fn a_deciding_turns_key_is_asked_for_the_message_it_decides_about() {
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"key":"mk_decide_key_value_0000000042","expires_at":1793400000,"models":["mafold-free"],"base_url":"https://api.mafold.ai/v1"}}"#,
        )
        .await;
        let mut env = Vec::new();
        assert!(held_step(&client, false, KeyFor::Decide("m-1"), &mut env).await.unwrap().is_none(), "off the wallet: nothing");
        assert!(env.is_empty() && seen.lock().unwrap().is_empty());
        let fuel = held_step(&client, true, KeyFor::Decide("m-1"), &mut env).await.unwrap().expect("minted");
        assert!(env.contains(&(KEY_ENV.to_string(), "mk_decide_key_value_0000000042".to_string())), "{:?}", env.len());
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /api/mintReplyKey"), "{req}");
        assert!(req.contains(r#""message_id":"m-1""#) && req.contains(r#""decide":true"#), "{req}");
        drop(fuel);
    }

    /// A turn the agent's own plugins started has no message at all: its key,
    /// the wallet's or the owner's own, is asked for the chat it runs in.
    #[tokio::test]
    async fn a_plugins_turn_asks_for_its_key_by_the_chat_it_runs_in() {
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"key":"mk_plugin_key_value_0000000042","expires_at":1793400000,"models":["mafold-free"],"base_url":"https://api.mafold.ai/v1"}}"#,
        )
        .await;
        let mut env = Vec::new();
        held_step(&client, true, KeyFor::Plugin("c-1"), &mut env).await.unwrap().expect("minted");
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /api/mintReplyKey") && req.contains(r#"{"plugin_in":"c-1"}"#), "{req}");
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"format":"anthropic","base_url":"https://proxy.example/","api_key":"sk-ant-own-key-value-0043"}}"#,
        )
        .await;
        key_step(&client, Some("ops"), KeyFor::Plugin("c-1"), &mut env).await.expect("opened");
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /api/openModelKey") && req.contains(r#"{"plugin_in":"c-1"}"#), "{req}");
    }

    /// A refusal is the turn's error in the server's own words — what the
    /// error card reads — not wrapped in the transport's.
    #[tokio::test]
    async fn a_refused_mint_is_the_turns_error_in_the_servers_words() {
        let (client, _) = api(
            "403 Forbidden",
            r#"{"ok":false,"error_code":403,"description":"wallet_grant_required: @ops no longer lets @ops:wallet spend from their wallet"}"#,
        )
        .await;
        let mut env = Vec::new();
        let why = step(&client, true, "d-7", &mut env).await.err().expect("refused");
        assert_eq!(why, "wallet_grant_required: @ops no longer lets @ops:wallet spend from their wallet");
        assert!(env.is_empty());
        assert_eq!(failure::classify(&why).kind, failure::FailureKind::Grant);
    }

    /// A typed key comes back from the api for the draft and joins the turn's
    /// env with its format and Base URL — masked while held.
    #[tokio::test]
    async fn a_typed_key_joins_the_turn_env_with_its_format_and_base() {
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"format":"anthropic","base_url":"https://proxy.example/","api_key":"sk-ant-own-key-value-0042"}}"#,
        )
        .await;
        let mut env = Vec::new();
        let masked = key_step(&client, Some("ops"), KeyFor::Draft("d-9"), &mut env).await.expect("opened");
        assert_eq!(
            env,
            vec![
                (OWN_KEY_FORMAT_ENV.to_string(), "anthropic".to_string()),
                (OWN_KEY_BASE_ENV.to_string(), "https://proxy.example".to_string()),
                (OWN_KEY_ENV.to_string(), "sk-ant-own-key-value-0042".to_string()),
            ]
        );
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.starts_with("POST /api/openModelKey") && req.contains(r#""message_id":"d-9""#), "{req}");
        let mut body = serde_json::json!({"content": "MAFOLD_OWN_KEY=sk-ant-own-key-value-0042"});
        assert_eq!(crate::conceal::scrub_outgoing("botEditDraft", &mut body, "mb_x"), 1);
        drop(masked);
    }

    /// A turn with no draft (a background-task update) asks about the reply
    /// it continues, as a deciding turn does on the wallet.
    #[tokio::test]
    async fn a_turn_without_a_draft_asks_about_the_reply_it_continues() {
        let (client, seen) = api(
            "200 OK",
            r#"{"ok":true,"result":{"format":"openai","base_url":"https://proxy.example/v1","api_key":"sk-own-key-value-0043"}}"#,
        )
        .await;
        let mut env = Vec::new();
        let masked = key_step(&client, Some("ops"), KeyFor::Decide("r-5"), &mut env).await.expect("opened");
        let req = seen.lock().unwrap()[0].clone();
        assert!(req.contains(r#""message_id":"r-5""#) && req.contains(r#""decide":true"#), "{req}");
        assert_eq!(env.last(), Some(&(OWN_KEY_ENV.to_string(), "sk-own-key-value-0043".to_string())));
        drop(masked);
    }

    /// The api's refusal is the turn's error in its own words.
    #[tokio::test]
    async fn a_refused_key_is_the_turns_error_in_the_servers_words() {
        let (client, _) = api(
            "403 Forbidden",
            r#"{"ok":false,"error_code":403,"description":"wallet_owner_only: This agent runs on @ops's own model key. Only @ops can start its replies."}"#,
        )
        .await;
        let mut env = Vec::new();
        let why = key_step(&client, Some("ops"), KeyFor::Draft("d-8"), &mut env).await.err().expect("refused");
        assert_eq!(why, failure::key_owner_only("ops"));
        assert!(env.is_empty());
    }

    /// A reply that charged nothing (a refusal, a failure before the first
    /// call) adds no card to a turn that has none.
    #[test]
    fn nothing_settled_and_nothing_charged_is_not_spent() {
        assert!(!spent(&RunStats { wallet: Some(vec![]), ..Default::default() }));
        assert!(!spent(&RunStats { wallet: Some(cost(0, 0).totals), ..Default::default() }));
        assert!(!spent(&RunStats::default()));
    }
}
