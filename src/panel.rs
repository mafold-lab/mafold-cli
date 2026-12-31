//! The agent's area at the top of the chat's ☰ menu (`setBotPanel`, ops
//! 12-07): the `mafold/agent-panel` card, and the facts it draws — what this
//! agent runs, where, on which model, whether it is replying right now, and
//! (for its owner only, `own`) what it runs on and how full that is.
//!
//! Facts, never copy: the card (`cards/agent-panel/src/model.ts`, the
//! contract) says them in the reader's language and time zone.
//!
//! Nothing here asks Anthropic anything. The supervisor's heartbeat already
//! reads every Claude login on this machine every five minutes and keeps each
//! answer in `~/.mafold/claude-usage/<account>.jsonl` (`seat_usage`); a turn
//! that hit a wall or was refused a sign-in leaves its mark in the accounts
//! registry. This reads those two files and the stored credentials, nothing
//! more, so N agents on one machine cost no extra probes.
//!
//! On a Codex plan (Mafold Harness on Codex, ops 12-10) every answer a turn
//! gets says how full the plan is ([`saw_codex`]). Only while idle, with
//! nothing kept that says it now, is the plan read here — at most every
//! [`CODEX_READ_EVERY`].
//!
//! When: at start, every [`REFRESH`] (so `at` never reads offline while the
//! computer is up), and whenever a turn starts or the last one ends
//! ([`turns`]) — then only if something besides `at` changed. Only while the
//! owner has `headerMenuV2`.

use mafold_harness::{CodexPool, CodexWindow};
use serde_json::{json, Map, Value};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use crate::seat_usage::{Reading, Window};

/// The card every agent this daemon runs shows.
pub const CARD: &str = "mafold/agent-panel";

/// The flag the ☰ menu's agent area is behind.
pub const FLAG: &str = "headerMenuV2";

/// How often the panel is written even when nothing changed: the card reads
/// `at` older than 20 minutes as a computer that stopped.
pub const REFRESH: Duration = Duration::from_secs(300);

/// A reading older than this says nothing about the window now.
const READING_TOO_OLD: i64 = 7 * 86_400;

/// At most this many limits ride `own` (the card reads 8).
const MAX_LIMITS: usize = 8;

/// While idle, the Codex plan is read at most this often ([`codex_unread`]):
/// every answer a turn gets says it anyway.
const CODEX_READ_EVERY: i64 = 30 * 60;

/// What this process knows that the files don't: turns in flight, the model
/// the last one actually ran, and how full its Codex plan was last said.
#[derive(Default)]
struct Live {
    active: usize,
    since: Option<i64>,
    model: Option<String>,
    /// Each pool of the Codex plan, and when it was said.
    codex: Vec<(i64, CodexPool)>,
}

fn live() -> &'static Mutex<Live> {
    static L: OnceLock<Mutex<Live>> = OnceLock::new();
    L.get_or_init(Default::default)
}

fn kick() -> &'static tokio::sync::Notify {
    static K: OnceLock<tokio::sync::Notify> = OnceLock::new();
    K.get_or_init(tokio::sync::Notify::new)
}

/// The turns in flight changed (`ExecCoord::publish_busy`): `since` is when
/// the oldest began. Wakes the writer when the agent went busy or idle.
pub fn turns(active: usize, since: Option<i64>) {
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    let flipped = (l.active == 0) != (active == 0);
    l.active = active;
    l.since = since;
    drop(l);
    if flipped {
        kick().notify_one();
    }
}

/// The owner changed the agent's config (`botConfigUpdated`): a model picked
/// on the area's chips shows there now, not after the next turn or 5 minutes.
pub fn config_changed() {
    kick().notify_one();
}

/// A turn's stats named the model it ran.
pub fn saw_model(model: &str) {
    let model = model.trim();
    if model.is_empty() {
        return;
    }
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    if l.model.as_deref() != Some(model) {
        l.model = Some(model.to_string());
    }
}

/// An answer a turn got on Codex, or the read made while idle, said how full
/// the plan is. Mafold Harness runs its turns in this process.
pub fn saw_codex(pools: Vec<CodexPool>) {
    let now = crate::accounts::now();
    let mut l = live().lock().unwrap_or_else(|e| e.into_inner());
    merge_pools(&mut l.codex, pools, now);
}

/// Each pool said replaces the one kept; the others stay as they were said.
fn merge_pools(kept: &mut Vec<(i64, CodexPool)>, said: Vec<CodexPool>, now: i64) {
    for p in said {
        kept.retain(|(_, k)| k.name != p.name);
        kept.push((now, p));
    }
}

/// One Claude login on this machine, as the files have it.
#[derive(Debug, Clone, PartialEq)]
pub struct Seat {
    pub name: String,
    /// Signed out, or refused on a real run: no turn can run on it.
    pub out: bool,
    /// An account-wide window is full until then (registry mark).
    pub full_until: Option<i64>,
    /// Its last reading, if any.
    pub reading: Option<Reading>,
}

/// Everything [`build`] reads.
#[derive(Debug, Clone)]
pub struct Inputs {
    /// The agent's display name.
    pub name: String,
    pub runtime: String,
    pub place: String,
    pub model: Option<String>,
    pub active: usize,
    pub since: Option<i64>,
    /// `getBot`'s `fuel` (`crate::fuel`): None = the runtime's own login.
    pub fuel: Option<String>,
    /// The login turns try first (`/account`, the sheet's `account`).
    pub preferred: String,
    /// In the order a turn tries them, `preferred` first. Empty when the
    /// agent doesn't run on Claude logins.
    pub seats: Vec<Seat>,
    /// Its Codex plan's pools as last said ([`saw_codex`]). Empty when the
    /// agent doesn't run on Codex.
    pub codex: Vec<(i64, CodexPool)>,
    pub now: i64,
}

/// Does this agent run on this machine's Claude logins?
pub fn on_claude_seats(runtime: &str, fuel: Option<&str>) -> bool {
    runtime == "claude-code" || (runtime == crate::harness::MAFOLD_HARNESS && crate::fuel::is_claude(fuel))
}

/// The panel's two halves: `data` (everyone) and `own` (its owner).
pub fn build(i: &Inputs) -> (Value, Value) {
    let seats = &i.seats;
    let usable = seats.iter().position(|s| !s.out && s.full_until.is_none_or(|t| t <= i.now));
    let claude = !seats.is_empty();

    let mut own = Map::new();
    let mut state = if i.active > 0 { "busy" } else { "ready" };

    if claude {
        own.insert(
            "fuel".into(),
            json!({
                "kind": "plan",
                "plan": "claude",
                "seat": usable.map(|u| seats[u].name.clone()).unwrap_or_else(|| i.preferred.clone()),
                "seats": seats.len(),
            }),
        );
        let mut limits: Vec<Value> = Vec::new();
        match usable {
            Some(u) => {
                if let Some(r) = &seats[u].reading {
                    limits.extend(windows(r, i.now));
                }
                if seats[u].name != i.preferred {
                    own.insert("switched".into(), json!(seats[u].name));
                }
            }
            None => {
                // No login can take a turn: full (waits for the first reset)
                // or signed out (waits for a person).
                let until = seats.iter().filter(|s| !s.out).filter_map(|s| s.full_until).min();
                let problem = match until {
                    Some(t) => json!({ "kind": "all_full", "until": t }),
                    None => json!({ "kind": "signed_out" }),
                };
                if i.active == 0 {
                    state = if until.is_some() { "waiting" } else { "stopped" };
                }
                own.insert("problem".into(), problem);
                if let Some(r) = seats.iter().find(|s| s.name == i.preferred).and_then(|s| s.reading.as_ref()) {
                    limits.extend(windows(r, i.now));
                }
            }
        }
        // Every other login, in one line each: the one the turn would have
        // run on (when it moved), and the backups.
        for (n, s) in seats.iter().enumerate() {
            if Some(n) == usable || (usable.is_none() && s.name == i.preferred) {
                continue;
            }
            limits.push(seat_line(s, i.now));
        }
        limits.truncate(MAX_LIMITS);
        own.insert("limits".into(), Value::Array(limits));
    } else {
        let fuel = i.fuel.as_deref();
        let f = if crate::fuel::is_wallet(fuel) {
            json!({ "kind": "wallet" })
        } else if crate::fuel::is_go(fuel) {
            json!({ "kind": "plan", "plan": "opencode-go" })
        } else if crate::fuel::is_codex(fuel) || i.runtime == "codex" {
            json!({ "kind": "plan", "plan": "codex" })
        } else if crate::fuel::is_key(fuel) {
            json!({ "kind": "key", "provider": "" })
        } else {
            Value::Null
        };
        if !f.is_null() {
            own.insert("fuel".into(), f);
        }
        own.insert("limits".into(), Value::Array(codex_limits(&i.codex, i.model.as_deref(), i.now)));
    }

    let mut data = json!({
        "v": 1,
        "name": i.name,
        "runtime": i.runtime,
        "where": i.place,
        "model": i.model.clone().unwrap_or_default(),
        "state": state,
        "at": i.now,
    });
    if state == "busy" {
        if let Some(s) = i.since {
            data["since"] = json!(s);
        }
    }
    (data, Value::Object(own))
}

/// A reading's windows as the card's limits. A window whose reset has passed
/// since it was read is unknown now, not still at its old percent.
fn windows(r: &Reading, now: i64) -> Vec<Value> {
    if now - r.t > READING_TOO_OLD {
        return Vec::new();
    }
    r.windows.iter().filter_map(|w| limit(w, now, None)).collect()
}

fn limit(w: &Window, now: i64, seat: Option<&str>) -> Option<Value> {
    let (kind, model) = match w.kind.as_str() {
        "session" | "five_hour" => ("session", None),
        "weekly_all" | "seven_day" => ("week", None),
        "weekly_scoped" => ("model", w.model.clone()),
        k => {
            let m = ["opus", "sonnet", "haiku", "fable"].into_iter().find(|m| k.ends_with(&format!("_{m}")))?;
            ("model", w.model.clone().or_else(|| Some(capitalized(m))))
        }
    };
    let rolled = w.resets.is_some_and(|t| t <= now);
    let mut v = json!({ "kind": kind, "pct": if rolled { Value::Null } else { json!(w.pct.round() as i64) } });
    if let Some(t) = w.resets.filter(|_| !rolled) {
        v["resets"] = json!(t);
    }
    if let Some(m) = model {
        v["model"] = json!(m);
    }
    if let Some(s) = seat {
        v["seat"] = json!(s);
    }
    Some(v)
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The pool an agent's turns on Codex draw on, and when it was said: the one
/// named after its model (`GPT-5.3-Codex-Spark`), else the account's.
fn codex_pool<'a>(pools: &'a [(i64, CodexPool)], model: Option<&str>) -> Option<&'a (i64, CodexPool)> {
    let model = model.unwrap_or_default().trim();
    pools
        .iter()
        .find(|(_, p)| p.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(model)))
        .or_else(|| pools.iter().find(|(_, p)| p.name.is_none()))
}

/// That pool's windows as the card's limits, the shorter first — only the
/// lengths the card has words for (5 hours, a week). A window whose reset has
/// passed since it was said is unknown now.
fn codex_limits(pools: &[(i64, CodexPool)], model: Option<&str>, now: i64) -> Vec<Value> {
    let Some((_, pool)) = codex_pool(pools, model).filter(|(t, _)| now - t <= READING_TOO_OLD) else {
        return Vec::new();
    };
    let mut windows: Vec<&CodexWindow> = pool.windows.iter().collect();
    windows.sort_by_key(|w| w.minutes);
    windows
        .into_iter()
        .filter_map(|w| {
            let kind = match w.minutes {
                300 => "session",
                10_080 => "weekly_all",
                _ => return None,
            };
            limit(&Window { kind: kind.into(), pct: w.pct, resets: w.resets, model: None }, now, None)
        })
        .collect()
}

/// Nothing kept says how full that pool is now: never said, said too long
/// ago, or a window started over since. Read again then, while idle.
fn codex_unread(pools: &[(i64, CodexPool)], model: Option<&str>, now: i64) -> bool {
    match codex_pool(pools, model) {
        None => true,
        Some((t, p)) => now - t > READING_TOO_OLD || p.windows.iter().any(|w| w.resets.is_some_and(|r| r <= now)),
    }
}

/// One line for a login the turn isn't running on: full until its reset,
/// else its fullest account-wide window, else unknown (an idle backup can
/// only be read once a turn runs on it).
fn seat_line(s: &Seat, now: i64) -> Value {
    if let Some(t) = s.full_until.filter(|t| *t > now) {
        return json!({ "kind": "week", "pct": 100, "resets": t, "seat": s.name });
    }
    let fullest = s
        .reading
        .as_ref()
        .filter(|r| now - r.t <= READING_TOO_OLD)
        .into_iter()
        .flat_map(|r| r.windows.iter())
        .filter(|w| matches!(w.kind.as_str(), "session" | "weekly_all" | "five_hour" | "seven_day"))
        .filter(|w| w.resets.is_none_or(|t| t > now))
        .max_by(|a, b| a.pct.total_cmp(&b.pct));
    match fullest.and_then(|w| limit(w, now, Some(&s.name))) {
        Some(v) if !s.out => v,
        _ => json!({ "kind": "week", "pct": null, "seat": s.name }),
    }
}

/// This machine's Claude logins in the order a turn tries them, read from
/// the files (no probe).
pub fn seats_here(preferred: &str, now: i64) -> Vec<Seat> {
    use crate::commands::StoredLogin;
    let reg = crate::accounts::load();
    reg.ordered(Some(preferred))
        .into_iter()
        .map(|a| {
            let env = a.env();
            let stored = crate::commands::stored_login(&env);
            let out = matches!(stored, StoredLogin::Missing | StoredLogin::Unreadable(_))
                || reg.refused(&a.name, crate::commands::credential_fingerprint(&env).as_deref());
            let full_until = reg.exhausted_at(&a.name, now).filter(|x| x.scope.is_none()).map(|x| x.until);
            let reading = crate::seat_usage::read_history(&crate::seat_usage::history_path(&a.name)).pop();
            Seat { name: a.name, out, full_until, reading }
        })
        .collect()
}

/// What the agent's settings say, handed in by the daemon each time.
pub struct Settings {
    pub runtime: String,
    pub model: Option<String>,
    pub fuel: Option<String>,
    pub account: Option<String>,
    /// Runs Mafold Harness on its owner's Codex login: the one to read the
    /// plan with while idle.
    pub codex: Option<CodexLogin>,
}

/// Whose Codex login an agent runs on, and which one they picked.
#[derive(Clone)]
pub struct CodexLogin {
    /// The api the owner's connections are listed on.
    pub base: String,
    /// None when what they picked needs no owner (this computer's own).
    pub owner: Option<String>,
    /// `getBot`'s `fuel_from`.
    pub from: Option<String>,
}

/// The model the area names: what the owner picked, else what the last turn
/// ran on — on Codex, else the one a turn would run (`codex_model`), as Codex
/// spells it.
fn shown_model(picked: Option<String>, ran: Option<String>, codex: bool) -> Option<String> {
    let model = picked.or(ran);
    if codex {
        return Some(crate::harness::codex_fuel::codex_model(model.as_deref()));
    }
    model
}

/// The inputs right now.
pub fn gather(s: Settings, name: &str, place: &str) -> Inputs {
    let now = crate::accounts::now();
    let (active, since, ran, codex) = {
        let l = live().lock().unwrap_or_else(|e| e.into_inner());
        (l.active, l.since, l.model.clone(), l.codex.clone())
    };
    let preferred = s.account.clone().unwrap_or_else(|| crate::accounts::DEFAULT.to_string());
    let seats = if on_claude_seats(&s.runtime, s.fuel.as_deref()) { seats_here(&preferred, now) } else { Vec::new() };
    let on_codex = s.codex.is_some();
    Inputs {
        name: name.chars().take(40).collect(),
        runtime: s.runtime,
        place: place.to_string(),
        model: shown_model(s.model, ran, on_codex),
        active,
        since,
        fuel: s.fuel,
        preferred,
        seats,
        codex: if on_codex { codex } else { Vec::new() },
        now,
    }
}

/// Read how full the Codex plan is when `i` says nothing current about it,
/// the agent is idle and the last read here was long enough ago.
async fn read_codex_if_unread(login: &CodexLogin, i: &mut Inputs, read_at: &mut Option<i64>) {
    if i.active > 0 || !codex_unread(&i.codex, i.model.as_deref(), i.now) || read_at.is_some_and(|t| i.now - t < CODEX_READ_EVERY) {
        return;
    }
    *read_at = Some(i.now);
    match crate::harness::codex_fuel::read_usage(&login.base, login.owner.as_deref(), login.from.as_deref()).await {
        Ok(Some(pools)) => {
            saw_codex(pools);
            i.codex = live().lock().unwrap_or_else(|e| e.into_inner()).codex.clone();
        }
        Ok(None) => {}
        Err(why) => eprintln!("panel: couldn't read how full the Codex plan is ({why}) — trying again in 30 min"),
    }
}

/// The same panel, `at` aside.
fn same(a: &Value, b: &Value) -> bool {
    let strip = |v: &Value| {
        let mut v = v.clone();
        if let Some(o) = v.get_mut("data").and_then(Value::as_object_mut) {
            o.remove("at");
        }
        v
    };
    strip(a) == strip(b)
}

/// When the panel is written next though nothing changed: [`REFRESH`] after
/// the last write. A kick that finds nothing new doesn't move it (ops 12-30:
/// a save in the agent's Space every 2 minutes kicked each time, `at` stood
/// still, and the card said Offline of an agent that was up).
struct Beat {
    due: tokio::time::Instant,
}

impl Beat {
    fn new() -> Self {
        Beat { due: tokio::time::Instant::now() + REFRESH }
    }

    /// The panel was just written, or tried: the next one is a full
    /// [`REFRESH`] away.
    fn wrote(&mut self) {
        self.due = tokio::time::Instant::now() + REFRESH;
    }

    /// Sleep until a kick or the write that is due; true when it is due.
    async fn next(&mut self, kick: &tokio::sync::Notify) -> bool {
        if tokio::time::timeout_at(self.due, kick.notified()).await.is_ok() {
            // A turn that ends right after it starts shouldn't cost two writes.
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        let due = tokio::time::Instant::now() >= self.due;
        if due {
            self.wrote();
        }
        due
    }
}

/// Write the panel now and then for as long as the daemon lives. `settings`
/// is asked each time (the owner can change the model or the seat live).
pub async fn keep<F>(client: crate::client::Client, name: String, place: String, settings: F)
where
    F: Fn() -> futures_util::future::BoxFuture<'static, Settings> + Send + 'static,
{
    let mut last: Option<Value> = None;
    let mut forced = true;
    let mut beat = Beat::new();
    let mut codex_read_at: Option<i64> = None;
    loop {
        if crate::flags::enabled(FLAG) {
            let s = settings().await;
            let codex = s.codex.clone();
            let mut i = gather(s, &name, &place);
            if let Some(login) = &codex {
                read_codex_if_unread(login, &mut i, &mut codex_read_at).await;
            }
            let (data, own) = build(&i);
            let panel = json!({ "card": CARD, "data": data, "own": own });
            if forced || last.as_ref().is_none_or(|l| !same(l, &panel)) {
                match client.call("setBotPanel", json!({ "panel": panel })).await {
                    Ok(_) => last = Some(panel),
                    Err(e) => eprintln!("panel: setBotPanel failed ({e:#}) — trying again on the next change or in 5 min"),
                }
                beat.wrote();
            }
        }
        forced = beat.next(kick()).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    /// An hour of [`Beat`], kicked every `every` seconds with nothing
    /// changed: when each write was due, in seconds.
    async fn an_hour_kicked_every(every: u64) -> Vec<u64> {
        let kick = std::sync::Arc::new(tokio::sync::Notify::new());
        let k = kick.clone();
        let kicks = tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(every)).await;
                k.notify_one();
            }
        });
        let start = tokio::time::Instant::now();
        let mut beat = Beat::new();
        let mut writes = Vec::new();
        while start.elapsed() < Duration::from_secs(3600) {
            if beat.next(&kick).await {
                writes.push(start.elapsed().as_secs());
            }
        }
        kicks.abort();
        writes
    }

    #[tokio::test(start_paused = true)]
    async fn kicks_that_change_nothing_never_hold_back_the_refresh() {
        // Every 2 minutes (a Garden card's file), every second, and never.
        for every in [120, 1, 100_000] {
            let writes = an_hour_kicked_every(every).await;
            assert!(writes.len() >= 11, "kicked every {every}s: {writes:?}");
            let mut before = 0;
            for w in writes {
                assert!(w - before <= REFRESH.as_secs() + 3, "kicked every {every}s: {before} → {w}");
                before = w;
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_write_for_a_change_puts_the_next_one_a_full_refresh_away() {
        let kick = tokio::sync::Notify::new();
        let mut beat = Beat::new();
        tokio::time::sleep(Duration::from_secs(200)).await;
        beat.wrote();
        let wrote = tokio::time::Instant::now();
        assert!(beat.next(&kick).await);
        assert_eq!(wrote.elapsed().as_secs(), REFRESH.as_secs());
    }

    fn w(kind: &str, pct: f64, resets: Option<i64>, model: Option<&str>) -> Window {
        Window { kind: kind.into(), pct, resets, model: model.map(str::to_string) }
    }

    fn seat(name: &str, out: bool, full_until: Option<i64>, windows: Vec<Window>) -> Seat {
        Seat {
            name: name.into(),
            out,
            full_until,
            reading: (!windows.is_empty()).then_some(Reading { t: NOW - 60, windows }),
        }
    }

    fn inputs(seats: Vec<Seat>) -> Inputs {
        Inputs {
            name: "Claude Code".into(),
            runtime: "claude-code".into(),
            place: "mafold.cicd".into(),
            model: Some("claude-opus-5-5".into()),
            active: 0,
            since: None,
            fuel: None,
            preferred: "default".into(),
            seats,
            codex: Vec::new(),
            now: NOW,
        }
    }

    #[test]
    fn a_claude_code_agent_on_its_default_seat() {
        let i = inputs(vec![
            seat("default", false, None, vec![
                w("session", 12.4, Some(NOW + 3600), None),
                w("weekly_all", 3.0, Some(NOW + 86_400), None),
                w("weekly_scoped", 0.0, Some(NOW + 86_400), Some("Fable")),
            ]),
            seat("redq", false, None, vec![w("weekly_all", 40.0, Some(NOW + 3 * 86_400), None)]),
        ]);
        let (data, own) = build(&i);
        assert_eq!(
            data,
            json!({ "v": 1, "name": "Claude Code", "runtime": "claude-code", "where": "mafold.cicd", "model": "claude-opus-5-5", "state": "ready", "at": NOW })
        );
        assert_eq!(
            own,
            json!({
                "fuel": { "kind": "plan", "plan": "claude", "seat": "default", "seats": 2 },
                "limits": [
                    { "kind": "session", "pct": 12, "resets": NOW + 3600 },
                    { "kind": "week", "pct": 3, "resets": NOW + 86_400 },
                    { "kind": "model", "pct": 0, "resets": NOW + 86_400, "model": "Fable" },
                    { "kind": "week", "pct": 40, "resets": NOW + 3 * 86_400, "seat": "redq" },
                ],
            })
        );
    }

    #[test]
    fn busy_says_since_when() {
        let mut i = inputs(vec![seat("default", false, None, vec![])]);
        i.active = 2;
        i.since = Some(NOW - 180);
        let (data, _) = build(&i);
        assert_eq!(data["state"], "busy");
        assert_eq!(data["since"], NOW - 180);
    }

    #[test]
    fn a_full_default_moves_turns_to_the_backup() {
        let i = inputs(vec![
            seat("default", false, Some(NOW + 86_400), vec![w("weekly_all", 100.0, Some(NOW + 86_400), None)]),
            seat("redq", false, None, vec![w("weekly_all", 18.0, Some(NOW + 2 * 86_400), None)]),
        ]);
        let (data, own) = build(&i);
        assert_eq!(data["state"], "ready");
        assert_eq!(own["switched"], "redq");
        assert_eq!(own["fuel"]["seat"], "redq");
        assert_eq!(own["limits"][0], json!({ "kind": "week", "pct": 18, "resets": NOW + 2 * 86_400 }));
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": 100, "resets": NOW + 86_400, "seat": "default" }));
    }

    #[test]
    fn every_seat_full_waits_for_the_first_reset() {
        let i = inputs(vec![
            seat("default", false, Some(NOW + 86_400), vec![w("weekly_all", 100.0, Some(NOW + 86_400), None)]),
            seat("redq", false, Some(NOW + 3600), vec![]),
        ]);
        let (data, own) = build(&i);
        assert_eq!(data["state"], "waiting");
        assert_eq!(own["problem"], json!({ "kind": "all_full", "until": NOW + 3600 }));
        assert!(own.get("switched").is_none());
        assert_eq!(own["limits"][0]["kind"], "week");
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": 100, "resets": NOW + 3600, "seat": "redq" }));
    }

    #[test]
    fn signed_out_everywhere_stops() {
        let i = inputs(vec![seat("default", true, None, vec![])]);
        let (data, own) = build(&i);
        assert_eq!(data["state"], "stopped");
        assert_eq!(own["problem"], json!({ "kind": "signed_out" }));
    }

    #[test]
    fn a_rolled_window_is_unknown_and_an_idle_backup_unread() {
        let i = inputs(vec![
            seat("default", false, None, vec![w("session", 92.0, Some(NOW - 10), None)]),
            seat("redq", false, None, vec![]),
        ]);
        let (_, own) = build(&i);
        assert_eq!(own["limits"][0], json!({ "kind": "session", "pct": null }));
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": null, "seat": "redq" }));
    }

    #[test]
    fn a_wallet_harness_says_its_fuel_and_no_limits() {
        let mut i = inputs(vec![]);
        i.runtime = "mafold-harness".into();
        i.fuel = Some("wallet".into());
        let (data, own) = build(&i);
        assert_eq!(data["runtime"], "mafold-harness");
        assert_eq!(own, json!({ "fuel": { "kind": "wallet" }, "limits": [] }));
    }

    #[test]
    fn only_at_moving_is_the_same_panel() {
        let i = inputs(vec![seat("default", false, None, vec![])]);
        let (d1, o1) = build(&i);
        let mut later = i.clone();
        later.now += 300;
        let (d2, o2) = build(&later);
        let a = json!({ "card": CARD, "data": d1, "own": o1 });
        let b = json!({ "card": CARD, "data": d2, "own": o2 });
        assert!(same(&a, &b));
        let mut busy = later.clone();
        busy.active = 1;
        let (d3, o3) = build(&busy);
        assert!(!same(&a, &json!({ "card": CARD, "data": d3, "own": o3 })));
    }

    fn pool(name: Option<&str>, windows: &[(i64, f64, i64)]) -> CodexPool {
        CodexPool {
            name: name.map(str::to_string),
            windows: windows.iter().map(|&(minutes, pct, resets)| CodexWindow { minutes, pct, resets: Some(resets) }).collect(),
        }
    }

    fn on_codex(model: &str, pools: Vec<CodexPool>) -> Inputs {
        let mut i = inputs(vec![]);
        i.runtime = "mafold-harness".into();
        i.fuel = Some("codex".into());
        i.model = Some(model.into());
        i.codex = pools.into_iter().map(|p| (NOW - 60, p)).collect();
        i
    }

    #[test]
    fn a_harness_on_codex_shows_its_plans_windows() {
        let spark = pool(Some("GPT-5.3-Codex-Spark"), &[(300, 80.0, NOW + 600), (10_080, 30.0, NOW + 86_400)]);
        let i = on_codex("gpt-5.6-sol", vec![pool(None, &[(10_080, 46.4, NOW + 3 * 86_400), (300, 12.0, NOW + 7200)]), spark.clone()]);
        let (data, own) = build(&i);
        assert_eq!(data["model"], "gpt-5.6-sol");
        assert_eq!(
            own,
            json!({
                "fuel": { "kind": "plan", "plan": "codex" },
                "limits": [
                    { "kind": "session", "pct": 12, "resets": NOW + 7200 },
                    { "kind": "week", "pct": 46, "resets": NOW + 3 * 86_400 },
                ],
            })
        );
        // On Spark, Spark's own pool is the one its turns draw on.
        let i = on_codex("gpt-5.3-codex-spark", vec![pool(None, &[(10_080, 46.0, NOW + 86_400)]), spark]);
        assert_eq!(build(&i).1["limits"][0], json!({ "kind": "session", "pct": 80, "resets": NOW + 600 }));
    }

    #[test]
    fn a_codex_window_that_started_over_is_unknown_and_read_again() {
        let i = on_codex("gpt-5.6-sol", vec![pool(None, &[(300, 97.0, NOW - 10), (10_080, 40.0, NOW + 86_400)])]);
        assert_eq!(build(&i).1["limits"][0], json!({ "kind": "session", "pct": null }));
        assert!(codex_unread(&i.codex, i.model.as_deref(), NOW));
        let fresh = on_codex("gpt-5.6-sol", vec![pool(None, &[(300, 3.0, NOW + 7200)])]);
        assert!(!codex_unread(&fresh.codex, fresh.model.as_deref(), NOW));
        // Never said, or only about another pool: read.
        assert!(codex_unread(&[], Some("gpt-5.6-sol"), NOW));
        let other = on_codex("gpt-5.6-sol", vec![pool(Some("GPT-5.3-Codex-Spark"), &[(300, 1.0, NOW + 60)])]);
        assert!(codex_unread(&other.codex, other.model.as_deref(), NOW));
        assert_eq!(build(&other).1["limits"], json!([]));
        // Said too long ago: says nothing now.
        let mut old = fresh.clone();
        old.codex[0].0 = NOW - READING_TOO_OLD - 1;
        assert_eq!(build(&old).1["limits"], json!([]));
        assert!(codex_unread(&old.codex, old.model.as_deref(), NOW));
    }

    #[test]
    fn a_pool_said_again_replaces_only_itself() {
        let mut kept = Vec::new();
        merge_pools(&mut kept, vec![pool(None, &[(300, 10.0, NOW + 60)]), pool(Some("Spark"), &[(300, 0.0, NOW + 60)])], NOW - 100);
        merge_pools(&mut kept, vec![pool(None, &[(300, 20.0, NOW + 60)])], NOW);
        assert_eq!(kept.len(), 2);
        assert_eq!(kept.iter().find(|(_, p)| p.name.is_none()).map(|(t, p)| (*t, p.windows[0].pct)), Some((NOW, 20.0)));
        assert_eq!(kept.iter().find(|(_, p)| p.name.is_some()).map(|(t, _)| *t), Some(NOW - 100));
    }

    #[test]
    fn on_codex_with_no_pick_the_model_a_turn_runs() {
        let default = mafold_core::mafold_types::connections::codex::DEFAULT_MODEL;
        assert_eq!(shown_model(None, None, true).as_deref(), Some(default));
        assert_eq!(shown_model(Some("codex/gpt-6.2-sol".into()), None, true).as_deref(), Some("gpt-6.2-sol"));
        assert_eq!(shown_model(None, Some("gpt-5.6-luna".into()), true).as_deref(), Some("gpt-5.6-luna"));
        assert_eq!(shown_model(None, None, false), None);
    }

    #[test]
    fn claude_seats_are_claude_code_or_the_harness_on_claude() {
        assert!(on_claude_seats("claude-code", None));
        assert!(on_claude_seats("mafold-harness", Some("claude")));
        assert!(!on_claude_seats("mafold-harness", Some("wallet")));
        assert!(!on_claude_seats("codex", None));
    }
}
