//! What is actually true of an agent right now: where it runs, what pays for
//! its replies, and how full each login it can use is. Its settings are the
//! other half (`mafold.toml`): what someone WANTS of it.
//!
//! The computer running the agent says it (`setBotPanel`'s `status`), the api
//! keeps the last one, and every place that shows usage reads it from here:
//! the ☰ menu's area, the agent's card on a Garden wall, Run details on a
//! reply, the hello card, and `status.json` in the agent's Space. Which login
//! a chat's replies spend depends on that chat's settings, so what is stored
//! is every login, and [`panel`] and [`usage`] work out one chat's answer.
//! The daemon draws the same numbers with the same function, for an api from
//! before this.
//!
//! Facts, never copy. Self-reported: never an input to who may do what.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

/// At most this many limits ride a panel's `own` (the card reads 8).
const MAX_LIMITS: usize = 8;

/// A reading older than this says nothing about the window now.
pub const READING_TOO_OLD: i64 = 7 * 86_400;

/// The machine's own login (`mafold-cli` `accounts::DEFAULT`).
pub const DEFAULT_LOGIN: &str = "default";

/// One usage window of a login, as its provider reports it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Window {
    /// The provider's own name: `session` (5 hours), `weekly_all`,
    /// `weekly_scoped` (one model's week), …
    pub kind: String,
    /// Percent used.
    pub pct: f64,
    /// When it starts over, epoch seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets: Option<i64>,
    /// The model a scoped window is for ("Fable").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Every window of a login (or of a Codex pool) at one moment.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Reading {
    /// Epoch seconds.
    pub at: i64,
    #[serde(default)]
    pub windows: Vec<Window>,
}

/// One Claude login on the agent's computer.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Login {
    pub name: String,
    /// Signed out, or refused on a real run: no turn can run on it.
    #[serde(default)]
    pub out: bool,
    /// An account-wide window is full until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_until: Option<i64>,
    /// Its plan ("Max (20x)"), when the computer knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reading: Option<Reading>,
}

/// One pool of a Codex plan: the account's (`name` None), or a model's own.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct Pool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub reading: Reading,
}

/// Everything the agent's computer says about it.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct AgentStatus {
    /// When it was said, epoch seconds.
    pub at: i64,
    /// The agent's display name.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub runtime: String,
    /// The computer it runs on.
    #[serde(default, rename = "where")]
    pub place: String,
    /// The model a reply runs with none picked: what the last one ran, or the
    /// runtime's own default where it is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Replies being written now, and since when the oldest is.
    #[serde(default)]
    pub active: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<i64>,
    /// What pays when it isn't one of `logins`: the panel card's `fuel`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fuel: Option<Value>,
    /// The Claude logins it can run on, in the order the computer tries them.
    /// Empty for an agent that doesn't run on Claude logins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub logins: Vec<Login>,
    /// Its Codex plan's pools. Empty when it doesn't run on Codex.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pools: Vec<Pool>,
}

/// What the settings say for one chat (or for every chat): the login its
/// replies prefer and the model picked. None = nothing picked.
#[derive(Debug, Clone, Copy, Default)]
pub struct Picked<'a> {
    pub account: Option<&'a str>,
    pub model: Option<&'a str>,
}

impl AgentStatus {
    /// Is this the same status, `at` aside?
    pub fn same(&self, other: &AgentStatus) -> bool {
        AgentStatus { at: 0, ..self.clone() } == AgentStatus { at: 0, ..other.clone() }
    }

    fn on_codex(&self) -> bool {
        self.fuel.as_ref().and_then(|f| f["plan"].as_str()) == Some("codex")
    }

    /// The model the next reply runs: the one picked, else what runs with none.
    pub fn runs(&self, p: Picked) -> Option<String> {
        let m = p.model.map(str::trim).filter(|m| !m.is_empty()).or(self.model.as_deref())?;
        let m = if self.on_codex() { m.strip_prefix("codex/").unwrap_or(m) } else { m };
        Some(m.to_string())
    }

    /// The logins in the order a turn tries them (`accounts::ordered`): the
    /// preferred one first, the rest as the computer has them.
    fn ordered(&self, preferred: &str) -> Vec<&Login> {
        let (mut first, rest): (Vec<&Login>, Vec<&Login>) = self.logins.iter().partition(|l| l.name == preferred);
        first.extend(rest);
        first
    }

    /// The login a turn would run on now, or the preferred one when none can.
    fn login<'a>(&'a self, preferred: &str, now: i64) -> Option<&'a Login> {
        let l = self.ordered(preferred);
        l.iter().find(|l| l.usable(now)).or_else(|| l.first()).copied()
    }

    /// The pool a turn on `model` draws on: the one named after the model
    /// (`GPT-5.3-Codex-Spark`), else the account's.
    pub fn pool(&self, model: Option<&str>) -> Option<&Pool> {
        let model = model.unwrap_or_default().trim();
        self.pools
            .iter()
            .find(|p| p.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(model)))
            .or_else(|| self.pools.iter().find(|p| p.name.is_none()))
    }
}

impl Login {
    fn usable(&self, now: i64) -> bool {
        !self.out && self.full_until.is_none_or(|t| t <= now)
    }

    /// `ok` | `full` | `signed_out`.
    pub fn state(&self, now: i64) -> &'static str {
        if self.out {
            "signed_out"
        } else if self.usable(now) {
            "ok"
        } else {
            "full"
        }
    }

    fn fresh(&self, now: i64) -> Option<&Reading> {
        self.reading.as_ref().filter(|r| now - r.at <= READING_TOO_OLD)
    }
}

/// The ☰ area's two halves for one chat's settings (the contract is
/// `cards/agent-panel/src/model.ts`): `data` for everyone, `own` for its owner.
pub fn panel(s: &AgentStatus, p: Picked, now: i64) -> (Value, Value) {
    let preferred = p.account.map(str::trim).filter(|a| !a.is_empty()).unwrap_or(DEFAULT_LOGIN);
    let logins = s.ordered(preferred);
    let usable = logins.iter().position(|l| l.usable(now));
    let model = s.runs(p);

    let mut own = Map::new();
    let mut state = if s.active > 0 { "busy" } else { "ready" };

    if !logins.is_empty() {
        own.insert(
            "fuel".into(),
            json!({
                "kind": "plan",
                "plan": "claude",
                "seat": usable.map_or(preferred, |u| logins[u].name.as_str()),
                "seats": logins.len(),
            }),
        );
        let mut limits: Vec<Value> = Vec::new();
        match usable {
            Some(u) => {
                limits.extend(logins[u].fresh(now).into_iter().flat_map(|r| windows(r, now)));
                if logins[u].name != preferred {
                    own.insert("switched".into(), json!(logins[u].name));
                }
            }
            None => {
                // No login can take a turn: full (waits for the first reset)
                // or signed out (waits for a person).
                let until = logins.iter().filter(|l| !l.out).filter_map(|l| l.full_until).min();
                let problem = match until {
                    Some(t) => json!({ "kind": "all_full", "until": t }),
                    None => json!({ "kind": "signed_out" }),
                };
                if s.active == 0 {
                    state = if until.is_some() { "waiting" } else { "stopped" };
                }
                own.insert("problem".into(), problem);
                let first = logins.iter().find(|l| l.name == preferred).and_then(|l| l.fresh(now));
                limits.extend(first.into_iter().flat_map(|r| windows(r, now)));
            }
        }
        // Every other login, in one line each: the one the turn would have
        // run on (when it moved), and the backups.
        for (n, l) in logins.iter().enumerate() {
            if Some(n) == usable || (usable.is_none() && l.name == preferred) {
                continue;
            }
            limits.push(login_line(l, now));
        }
        limits.truncate(MAX_LIMITS);
        own.insert("limits".into(), Value::Array(limits));
    } else {
        if let Some(f) = &s.fuel {
            own.insert("fuel".into(), f.clone());
        }
        let limits: Vec<Value> = pool_windows(s, model.as_deref(), now).into_iter().filter_map(|w| limit(&w, now, None)).collect();
        own.insert("limits".into(), Value::Array(limits));
    }

    let mut data = json!({
        "v": 1,
        "name": s.name,
        "runtime": s.runtime,
        "where": s.place,
        "model": model.unwrap_or_default(),
        "state": state,
        "at": s.at,
    });
    if state == "busy" {
        if let Some(t) = s.since {
            data["since"] = json!(t);
        }
    }
    (data, Value::Object(own))
}

/// The windows at the head of Run details and in the hello card, for one
/// chat's settings: those of the login its next reply runs on, or of its Codex
/// pool. A window that started over since it was read is left out: nobody
/// knows its number yet. None when there is nothing to show.
pub fn usage(s: &AgentStatus, p: Picked, now: i64) -> Option<Value> {
    let preferred = p.account.map(str::trim).filter(|a| !a.is_empty()).unwrap_or(DEFAULT_LOGIN);
    let (windows, tier, at) = if s.logins.is_empty() {
        let model = s.runs(p);
        (pool_windows(s, model.as_deref(), now), None, s.pool(model.as_deref())?.reading.at)
    } else {
        let l = s.login(preferred, now)?;
        let r = l.fresh(now)?;
        (r.windows.clone(), l.tier.clone(), r.at)
    };
    let limits: Vec<Value> = windows
        .iter()
        .filter(|w| w.resets.is_none_or(|t| t > now))
        .map(|w| {
            let mut v = json!({ "kind": w.kind, "label": label(w), "percent": w.pct });
            if let Some(t) = w.resets {
                v["resets_at"] = json!(t);
            }
            v
        })
        .collect();
    (!limits.is_empty()).then(|| {
        let mut v = json!({ "limits": limits, "checked_at": at });
        if let Some(t) = tier {
            v["tier"] = json!(t);
        }
        v
    })
}

/// `Session`, `Week (all models)`, `Week (Fable)`: the words Run details
/// reads a scoped window's model out of (`scopeOf`).
fn label(w: &Window) -> String {
    match (w.kind.as_str(), &w.model) {
        ("session" | "five_hour", _) => "Session".into(),
        ("weekly_all" | "seven_day", _) => "Week (all models)".into(),
        (_, Some(m)) => format!("Week ({m})"),
        (k, None) => k.replace('_', " "),
    }
}

/// A reading's windows as the card's limits. A window whose reset has passed
/// since it was read is unknown now, not still at its old percent.
fn windows(r: &Reading, now: i64) -> Vec<Value> {
    r.windows.iter().filter_map(|w| limit(w, now, None)).collect()
}

fn limit(w: &Window, now: i64, login: Option<&str>) -> Option<Value> {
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
    if let Some(l) = login {
        v["seat"] = json!(l);
    }
    Some(v)
}

fn capitalized(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The windows of the Codex pool `model` draws on.
fn pool_windows(s: &AgentStatus, model: Option<&str>, now: i64) -> Vec<Window> {
    s.pool(model).filter(|p| now - p.reading.at <= READING_TOO_OLD).map(|p| p.reading.windows.clone()).unwrap_or_default()
}

/// One line for a login the turn isn't running on: full until its reset,
/// else its fullest account-wide window, else unknown (an idle backup can
/// only be read once a turn runs on it).
fn login_line(l: &Login, now: i64) -> Value {
    if let Some(t) = l.full_until.filter(|t| *t > now) {
        return json!({ "kind": "week", "pct": 100, "resets": t, "seat": l.name });
    }
    let fullest = l
        .fresh(now)
        .into_iter()
        .flat_map(|r| r.windows.iter())
        .filter(|w| matches!(w.kind.as_str(), "session" | "weekly_all" | "five_hour" | "seven_day"))
        .filter(|w| w.resets.is_none_or(|t| t > now))
        .max_by(|a, b| a.pct.total_cmp(&b.pct));
    match fullest.and_then(|w| limit(w, now, Some(&l.name))) {
        Some(v) if !l.out => v,
        _ => json!({ "kind": "week", "pct": null, "seat": l.name }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    fn w(kind: &str, pct: f64, resets: Option<i64>, model: Option<&str>) -> Window {
        Window { kind: kind.into(), pct, resets, model: model.map(str::to_string) }
    }

    fn login(name: &str, out: bool, full_until: Option<i64>, windows: Vec<Window>) -> Login {
        Login { name: name.into(), out, full_until, tier: None, reading: (!windows.is_empty()).then_some(Reading { at: NOW - 60, windows }) }
    }

    fn status(logins: Vec<Login>) -> AgentStatus {
        AgentStatus {
            at: NOW,
            name: "Claude Code".into(),
            runtime: "claude-code".into(),
            place: "mafold.cicd".into(),
            model: Some("claude-opus-5-5".into()),
            logins,
            ..Default::default()
        }
    }

    fn all() -> Picked<'static> {
        Picked::default()
    }

    fn two() -> AgentStatus {
        status(vec![
            login("default", false, None, vec![
                w("session", 12.4, Some(NOW + 3600), None),
                w("weekly_all", 3.0, Some(NOW + 86_400), None),
                w("weekly_scoped", 0.0, Some(NOW + 86_400), Some("Fable")),
            ]),
            login("redq", false, None, vec![w("weekly_all", 40.0, Some(NOW + 3 * 86_400), None)]),
        ])
    }

    #[test]
    fn a_claude_code_agent_on_its_default_login() {
        let (data, own) = panel(&two(), all(), NOW);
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

    /// The point of keeping every login: a chat on another one shows that
    /// one's numbers, in the ☰ area and in Run details alike.
    #[test]
    fn a_chat_on_another_login_shows_that_logins_numbers() {
        let s = two();
        let there = Picked { account: Some("redq"), model: Some("fable") };
        let (data, own) = panel(&s, there, NOW);
        assert_eq!(data["model"], "fable");
        assert_eq!(own["fuel"]["seat"], "redq");
        assert_eq!(own["limits"][0], json!({ "kind": "week", "pct": 40, "resets": NOW + 3 * 86_400 }));
        assert!(own.get("switched").is_none(), "it runs where it was set to");
        let u = usage(&s, there, NOW).unwrap();
        assert_eq!(u["limits"], json!([{ "kind": "weekly_all", "label": "Week (all models)", "percent": 40.0, "resets_at": NOW + 3 * 86_400 }]));
        assert_eq!(usage(&s, all(), NOW).unwrap()["limits"][2]["label"], "Week (Fable)");
        // A name this computer doesn't have is no login: the machine's order.
        assert_eq!(usage(&s, Picked { account: Some("gone"), model: None }, NOW).unwrap()["limits"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn a_full_login_hands_over_in_both_places() {
        let s = status(vec![
            login("default", false, Some(NOW + 86_400), vec![w("weekly_all", 100.0, Some(NOW + 86_400), None)]),
            login("redq", false, None, vec![w("weekly_all", 18.0, Some(NOW + 2 * 86_400), None)]),
        ]);
        let (data, own) = panel(&s, all(), NOW);
        assert_eq!(data["state"], "ready");
        assert_eq!((&own["switched"], &own["fuel"]["seat"]), (&json!("redq"), &json!("redq")));
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": 100, "resets": NOW + 86_400, "seat": "default" }));
        assert_eq!(usage(&s, all(), NOW).unwrap()["limits"][0]["percent"], 18.0);
    }

    #[test]
    fn no_login_left_waits_or_stops() {
        let s = status(vec![
            login("default", false, Some(NOW + 86_400), vec![w("weekly_all", 100.0, Some(NOW + 86_400), None)]),
            login("redq", false, Some(NOW + 3600), vec![]),
        ]);
        let (data, own) = panel(&s, all(), NOW);
        assert_eq!(data["state"], "waiting");
        assert_eq!(own["problem"], json!({ "kind": "all_full", "until": NOW + 3600 }));
        assert!(own.get("switched").is_none());
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": 100, "resets": NOW + 3600, "seat": "redq" }));

        let (data, own) = panel(&status(vec![login("default", true, None, vec![])]), all(), NOW);
        assert_eq!((&data["state"], &own["problem"]), (&json!("stopped"), &json!({ "kind": "signed_out" })));
    }

    #[test]
    fn a_window_that_started_over_is_unknown() {
        let s = status(vec![login("default", false, None, vec![w("session", 92.0, Some(NOW - 10), None)]), login("redq", false, None, vec![])]);
        let (_, own) = panel(&s, all(), NOW);
        assert_eq!(own["limits"][0], json!({ "kind": "session", "pct": null }));
        assert_eq!(own["limits"][1], json!({ "kind": "week", "pct": null, "seat": "redq" }));
        assert!(usage(&s, all(), NOW).is_none(), "Run details has no blank bar");
    }

    #[test]
    fn busy_says_since_when_and_a_wallet_has_no_limits() {
        let mut s = status(vec![]);
        (s.active, s.since, s.fuel) = (2, Some(NOW - 180), Some(json!({ "kind": "wallet" })));
        let (data, own) = panel(&s, all(), NOW);
        assert_eq!((&data["state"], &data["since"]), (&json!("busy"), &json!(NOW - 180)));
        assert_eq!(own, json!({ "fuel": { "kind": "wallet" }, "limits": [] }));
        assert!(usage(&s, all(), NOW).is_none());
    }

    #[test]
    fn a_codex_plan_shows_the_pool_the_model_draws_on_everywhere() {
        let pool = |name: Option<&str>, session: f64| Pool {
            name: name.map(str::to_string),
            reading: Reading { at: NOW - 60, windows: vec![w("session", session, Some(NOW + 600), None), w("weekly_all", 46.4, Some(NOW + 86_400), None)] },
        };
        let mut s = status(vec![]);
        s.model = Some("gpt-5.6-sol".into());
        s.fuel = Some(json!({ "kind": "plan", "plan": "codex" }));
        s.pools = vec![pool(None, 12.0), pool(Some("GPT-5.3-Codex-Spark"), 80.0)];
        let (data, own) = panel(&s, all(), NOW);
        assert_eq!(data["model"], "gpt-5.6-sol");
        assert_eq!(own["limits"], json!([{ "kind": "session", "pct": 12, "resets": NOW + 600 }, { "kind": "week", "pct": 46, "resets": NOW + 86_400 }]));
        assert_eq!(usage(&s, all(), NOW).unwrap()["limits"][0]["percent"], 12.0);
        let spark = Picked { account: None, model: Some("codex/gpt-5.3-codex-spark") };
        assert_eq!(panel(&s, spark, NOW).0["model"], "gpt-5.3-codex-spark");
        assert_eq!(usage(&s, spark, NOW).unwrap()["limits"][0]["percent"], 80.0);
        s.pools[0].reading.at = NOW - READING_TOO_OLD - 1;
        assert!(usage(&s, all(), NOW).is_none(), "said too long ago");
    }

    #[test]
    fn only_at_moving_is_the_same_status() {
        let (a, mut b) = (two(), two());
        b.at += 300;
        assert!(a.same(&b));
        b.active = 1;
        assert!(!a.same(&b));
        let back: AgentStatus = serde_json::from_value(serde_json::to_value(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }
}
