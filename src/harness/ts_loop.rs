//! A Mafold Harness turn whose loop is TypeScript: the working folder's
//! `mafold.harness.ts`, written with `@mafold/harness` (ops 12-17
//! «他要能够通过ts来拼一个完整的harness 能借力原本rust基建的»; flag `tsHarness`).
//!
//! Everything but the loop is what a Mafold Harness turn already builds in
//! [`super::mafold_harness`] — fuel and runtime, the computer's tools and the
//! server's, the session, Stop, the steer mailbox, the tap the reply is drawn
//! from. This file finds the loop, runs it under Node, hands the built turn
//! to mafold-harness's bridge, and serves what reaches past one turn
//! ([`TsHost`], ops 12-17 «Outside the turn中间基本都是需要能做到的»).
//!
//! - **Read again on change.** A loop runs in its own Node process. By
//!   default one per turn; a loop that says `keepAlive` stays up between
//!   turns (its timers and memory with it) until a file it loaded changes,
//!   it dies, or it is left behind at Stop. Either way: save the file, and
//!   the next message runs the new code. Nothing to restart or release.
//! - **Up with the daemon** ([`keep_up`], ops 12-23 «先补口子»). A file that
//!   says `keepAlive`, or whose plugins have a `loop/start` hook, is started
//!   with the daemon and kept up: ONE process per agent runs that hook, so no
//!   timer in it ever runs twice. Between turns it may start one ([`Waker`]).
//! - **The SDK is this CLI's.** `import "@mafold/harness"` resolves to the copy
//!   carried in this binary (`mafold-harness/ts/src`), written out once per
//!   version — always the one that speaks this CLI's protocol.
//! - **The key stays here.** The process gets the shell's environment
//!   ([`super::computer::shell_env`]: the fuel scrubbed), as `Bash` does; the
//!   model steps it asks for are made by the daemon. A connection it uses
//!   goes through this CLI's own `mafold connection` — the grant checked, the
//!   secret masked in what comes back, `fetch` only to the hosts the file
//!   names.
//! - **Plugins from npm** (ops 12-19 «Both, one go»). A package the file
//!   names and its folder doesn't hold is fetched here, into this agent's
//!   own folder (`~/.mafold/harness-ts/plugins/<agent>`), with
//!   `--ignore-scripts`: nothing of it runs but what the loop imports. What
//!   the file loads is listed in the agent's settings, `[run] plugins` in
//!   mafold.toml — where web ▸ the agent's Settings ▸ Plugins switches each
//!   on or off, and where the loop hears which are off.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use mafold_harness::bridge::{self, Host};
use mafold_harness::kernel;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::computer::SCRUB;
use super::TurnProc;

/// The flag (mafold-types `flags.rs`), read as the bot.
pub const FLAG: &str = "tsHarness";

/// The names a loop goes by in the working folder, first found wins.
pub const ENTRIES: &[&str] = &["mafold.harness.ts", "mafold.harness.mts", "mafold.harness.js", "mafold.harness.mjs"];

use mafold_harness::bridge::{SDK_HOOKS, SDK_INDEX, SDK_TYPES};

/// What a turn answers when Node isn't here to run its loop.
pub const NO_NODE: &str = "This agent's loop is TypeScript (mafold.harness.ts), and Node.js 22.18 or newer isn't installed on its computer, so nothing ran.";

/// The most an agent's store holds, all keys together.
const STORE_CAP: usize = 8 << 20;

/// The loop in `workdir`, when it has one.
pub fn entry(workdir: &str) -> Option<PathBuf> {
    ENTRIES.iter().map(|n| Path::new(workdir).join(n)).find(|p| p.is_file())
}

fn mafold_dir() -> PathBuf {
    crate::platform::home_dir().unwrap_or_else(std::env::temp_dir).join(".mafold").join("harness-ts")
}

/// The SDK as this binary carries it, on disk under `~/.mafold/harness-ts/<ver>/`.
fn sdk_dir() -> std::io::Result<PathBuf> {
    let dir = mafold_dir().join(format!("{}-{:016x}", env!("CARGO_PKG_VERSION"), sdk_hash()));
    if !dir.join("hooks.mjs").is_file() {
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join("index.mjs"), SDK_INDEX)?;
        std::fs::write(dir.join("index.d.ts"), SDK_TYPES)?;
        // Last: its presence says the others are whole.
        std::fs::write(dir.join("hooks.mjs"), SDK_HOOKS)?;
    }
    Ok(dir)
}

fn sdk_hash() -> u64 {
    fnv(SDK_INDEX.as_bytes()) ^ fnv(SDK_HOOKS.as_bytes())
}

fn fnv(s: &[u8]) -> u64 {
    s.iter().fold(0xcbf29ce484222325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100000001b3))
}

/// `file:///…` for `--import`, which takes a URL (a bare `C:\…` is a scheme).
fn file_url(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = s.strip_prefix("//?/").unwrap_or(&s).to_string();
    if s.starts_with('/') {
        format!("file://{s}")
    } else {
        format!("file:///{s}")
    }
}

/// A process of ours with the shell's environment: the daemon's minus the
/// fuel, this daemon's `mafold` first on PATH, the turn's own on top — what
/// `Bash` runs with.
fn shell_command(program: &Path, env: &[(String, String)]) -> tokio::process::Command {
    let mut cmd = crate::platform::command(program);
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy();
        if SCRUB.iter().any(|p| k.starts_with(p)) {
            cmd.env_remove(k.as_ref());
        }
    }
    if let Some(path) = super::path_with_own_bin() {
        cmd.env("PATH", path);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd
}

// ── what reaches past one turn ──────────────────────────────────────────────

/// What a loop is served beyond the turn's own parts — in a turn, and
/// between turns for a loop kept alive (the last turn's).
pub struct TsHost {
    /// The agent's handle.
    pub agent: String,
    /// The daemon's own client, as the agent.
    pub client: Option<crate::client::Client>,
    /// The shell's environment for `mafold connection` (the turn's identity).
    pub env: Vec<(String, String)>,
}

/// Where a plugin asks to wake the agent (`wake` in the SDK), and what it says.
#[derive(Debug, Clone, PartialEq)]
pub struct Wake {
    pub chat: String,
    pub channel: Option<String>,
    pub thread: Option<String>,
    pub text: String,
}

/// Starts a turn nobody's message is behind: the agent's daemon has one, and
/// the inbox loop another. `Ok` = taken; the turn runs when it can.
#[async_trait::async_trait]
pub trait Waker: Send + Sync {
    async fn wake(&self, w: Wake) -> Result<(), String>;
}

static WAKER: OnceLock<Arc<dyn Waker>> = OnceLock::new();

/// This process's way to start a turn (once: one process, one agent).
pub fn set_waker(w: Arc<dyn Waker>) {
    let _ = WAKER.set(w);
}

fn wake_of(p: &Value) -> Result<Wake, String> {
    let of = |k: &str| p[k].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
    let chat = of("chat").ok_or("wake needs a chat (its id, or @username)")?;
    let text = of("text").ok_or("wake needs text: what the agent should know")?;
    Ok(Wake { chat, channel: of("channel"), thread: of("thread"), text })
}

const HOST_SERVICES: &[&str] = &[
    "store.get",
    "store.set",
    "store.keys",
    "settings.read",
    "settings.write",
    "mafold.call",
    "connections.call",
    "connections.fetch",
    "plugins.install",
    "plugins.report",
];

#[async_trait::async_trait]
impl Host for TsHost {
    fn services(&self) -> Vec<String> {
        HOST_SERVICES.iter().copied().chain(WAKER.get().map(|_| "wake")).map(str::to_string).collect()
    }

    async fn call(&self, method: &str, p: &Value) -> Option<Result<Value, String>> {
        let str_of = |k: &str| p[k].as_str().unwrap_or_default().to_string();
        Some(match method {
            "store.get" => store_get(&self.agent, &str_of("key")).map(|v| json!({ "value": v })),
            "store.set" => store_set(&self.agent, &str_of("key"), p.get("value").cloned().unwrap_or(Value::Null)).map(|_| Value::Null),
            "store.keys" => store_keys(&self.agent, &str_of("prefix")).map(|k| json!({ "keys": k })),
            "settings.read" => settings_file(&self.agent, p["file"].as_str()).map(|(file, path)| {
                json!({ "file": file, "path": path, "text": std::fs::read_to_string(&path).ok() })
            }),
            "settings.write" => match settings_file(&self.agent, p["file"].as_str()) {
                Err(e) => Err(e),
                Ok((file, path)) => match p["text"].as_str() {
                    None => Err("settings.write needs text".into()),
                    Some(text) => std::fs::write(&path, text)
                        .map(|_| json!({ "file": file, "path": path }))
                        .map_err(|e| format!("couldn't write {}: {e}", path.display())),
                },
            },
            "mafold.call" => match &self.client {
                None => Err("no Mafold client on this turn".into()),
                Some(c) => {
                    let method = str_of("method");
                    if method.is_empty() {
                        Err("mafold.call needs a method".into())
                    } else {
                        c.call(&method, p.get("params").cloned().filter(Value::is_object).unwrap_or_else(|| json!({})))
                            .await
                            .map_err(|e| format!("{e:#}"))
                    }
                }
            },
            "connections.call" => {
                let params = p.get("params").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
                self.mafold(&["connection", "call", &str_of("name"), &str_of("method"), "--params", &params.to_string(), "--json"]).await
            }
            "connections.fetch" => {
                let request = p.get("request").cloned().unwrap_or_else(|| json!({}));
                self.mafold(&["connection", "fetch", &str_of("name"), "--request", &request.to_string()]).await
            }
            "plugins.install" => self.install(&str_of("spec")).await,
            "plugins.report" => plugins_report(&self.agent, &p["plugins"]),
            "wake" => match (WAKER.get(), wake_of(p)) {
                (None, _) => return None,
                (_, Err(e)) => Err(e),
                (Some(w), Ok(ask)) => w.wake(ask).await.map(|_| json!({})),
            },
            _ => return None,
        })
    }
}

impl TsHost {
    /// This CLI's own `mafold <args…>` in the shell's environment — the turn's
    /// identity, so the grant a connection needs is checked as for `Bash` —
    /// answered by the JSON line it prints last.
    async fn mafold(&self, args: &[&str]) -> Result<Value, String> {
        let exe = std::env::var_os("MAFOLD_DEV_SELF_EXE")
            .map(PathBuf::from)
            .or_else(|| crate::platform::current_exe().ok())
            .ok_or("can't find this mafold")?;
        let mut cmd = shell_command(&exe, &self.env);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let out = tokio::time::timeout(std::time::Duration::from_secs(330), cmd.output())
            .await
            .map_err(|_| format!("`mafold {}` took too long", args[..2].join(" ")))?
            .map_err(|e| format!("couldn't run mafold: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let why = err.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('·')).collect::<Vec<_>>().join(" ");
            let why = why.strip_prefix("Error: ").unwrap_or(&why).to_string();
            return Err(if why.is_empty() { format!("`mafold {}` failed", args[..2].join(" ")) } else { why.chars().take(600).collect() });
        }
        let last = stdout.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("null");
        Ok(serde_json::from_str(last).unwrap_or_else(|_| Value::String(stdout.trim().to_string())))
    }
}

impl TsHost {
    /// `npm install` one package into this agent's plugin folder — scripts
    /// off, so fetching it runs nothing — one install at a time.
    async fn install(&self, spec: &str) -> Result<Value, String> {
        if !npm_spec_ok(spec) {
            return Err(format!("{spec:?} isn't an npm package (a name, or name@version)"));
        }
        let npm = super::resolve("npm").ok_or_else(|| format!("npm isn't installed on this computer, so plugin {spec} can't be fetched"))?;
        static ONE: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
        let _one = ONE.get_or_init(|| tokio::sync::Mutex::new(())).lock().await;
        let dir = plugins_dir(&self.agent);
        std::fs::create_dir_all(&dir).map_err(|e| format!("couldn't make {}: {e}", dir.display()))?;
        plugins_folder(&dir).map_err(|e| format!("couldn't set up {}: {e}", dir.display()))?;
        let mut cmd = shell_command(&npm, &self.env);
        cmd.args(["install", "--ignore-scripts", "--no-audit", "--no-fund", "--omit=dev", "--save", spec])
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let out = tokio::time::timeout(std::time::Duration::from_secs(180), cmd.output())
            .await
            .map_err(|_| format!("fetching {spec} took over 3 minutes"))?
            .map_err(|e| format!("couldn't run npm: {e}"))?;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let why: Vec<&str> = err.lines().map(str::trim).filter(|l| l.starts_with("npm error") || l.starts_with("npm ERR!")).take(4).collect();
            return Err(format!("npm couldn't fetch {spec}: {}", if why.is_empty() { err.trim().chars().take(400).collect() } else { why.join(" ") }));
        }
        Ok(json!({ "dir": dir }))
    }
}

/// The SDK's name on npm, where it isn't published: a loop's
/// `import "@mafold/harness"` is answered by the copy in this binary (`SDK_HOOKS`).
const SDK_NAME: &str = "@mafold/harness";
/// The folder standing in for it beside the fetched plugins.
const SDK_STAND_IN: &str = "mafold-harness";

/// `dir` ready for `npm install`: a `package.json` that answers `@mafold/harness`
/// with an empty package beside it. npm fetches what a package names in
/// `peerDependencies`, so a plugin that names the SDK, as it should, was a 404.
/// Whether the versions fit is the SDK's to say (`openPackage`), in words.
fn plugins_folder(dir: &Path) -> std::io::Result<()> {
    let stand_in = dir.join(SDK_STAND_IN);
    std::fs::create_dir_all(&stand_in)?;
    std::fs::write(stand_in.join("package.json"), json!({ "name": SDK_NAME, "version": "0.0.0", "private": true }).to_string())?;
    let file = dir.join("package.json");
    let had = std::fs::read_to_string(&file).unwrap_or_default();
    let mut pkg = match serde_json::from_str::<Value>(&had) {
        Ok(v) if v.is_object() => v,
        _ => json!({ "private": true, "description": "Plugins mafold fetched for this agent's mafold.harness.ts" }),
    };
    if !pkg["overrides"].is_object() {
        pkg["overrides"] = json!({});
    }
    pkg["overrides"][SDK_NAME] = json!(format!("file:./{SDK_STAND_IN}"));
    let next = format!("{pkg:#}\n");
    if next != had {
        std::fs::write(&file, next)?;
    }
    Ok(())
}

/// What a check of one plugin prints its answer after: a plugin may log as it loads.
const PROBE_MARK: &str = "mafold-plugin:";

/// Does `spec` load for this agent? Fetched if it isn't here yet, then
/// opened as a turn opens it, but not set up: its id, or why it doesn't
/// load (`mafold plugins add`).
pub async fn check_plugin(agent: &str, workdir: &str, spec: &str) -> Result<String, String> {
    let node = super::resolve("node").ok_or("Node.js 22.18 or newer isn't installed on this computer, and plugins run on it")?;
    let sdk = sdk_dir().map_err(|e| format!("couldn't write the harness SDK: {e}"))?;
    let dir = plugins_dir(agent);
    let probe = || async {
        let code = format!(
            "import {{ _probe }} from \"{SDK_NAME}\"\nconst [spec, ...dirs] = process.argv.slice(1)\nconst r = await _probe(spec, dirs)\nprocess.stdout.write(\"\\n{PROBE_MARK}\" + JSON.stringify(r) + \"\\n\", () => process.exit(0))"
        );
        let mut cmd = shell_command(&node, &[]);
        cmd.arg("--import").arg(file_url(&sdk.join("hooks.mjs"))).args(["--input-type=module", "-e", &code, "--", spec, workdir]).arg(&dir);
        cmd.current_dir(workdir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let out = tokio::time::timeout(std::time::Duration::from_secs(30), cmd.output())
            .await
            .map_err(|_| "it was still loading after 30s".to_string())?
            .map_err(|e| format!("couldn't run node: {e}"))?;
        let said = String::from_utf8_lossy(&out.stdout);
        said.lines().rev().find_map(|l| serde_json::from_str::<Value>(l.strip_prefix(PROBE_MARK)?).ok()).ok_or_else(|| {
            let err = String::from_utf8_lossy(&out.stderr);
            let why = err.lines().map(str::trim).find(|l| l.contains("Error")).unwrap_or("node stopped without an answer");
            why.chars().take(400).collect::<String>()
        })
    };
    let mut said = probe().await?;
    if said["missing"] == json!(true) {
        TsHost { agent: agent.to_string(), client: None, env: Vec::new() }.install(spec).await?;
        said = probe().await?;
    }
    match (said["id"].as_str(), said["error"].as_str()) {
        (Some(id), _) => Ok(id.to_string()),
        (None, Some(e)) => Err(e.to_string()),
        (None, None) => Err(format!("npm fetched {spec}, but it isn't in {}", dir.display())),
    }
}

/// Where the plugins fetched for `agent` live.
pub fn plugins_dir(agent: &str) -> PathBuf {
    mafold_dir().join("plugins").join(file_name(agent))
}

/// A name every computer can hold as a file name.
fn file_name(agent: &str) -> String {
    agent.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect()
}

/// An npm package by name, maybe with a version or range: never a path, a
/// URL or a git remote — those are the file's own `import`s to make.
pub(crate) fn npm_spec_ok(spec: &str) -> bool {
    let (name, version) = match spec[1.min(spec.len())..].find('@') {
        Some(at) => (&spec[..at + 1], Some(&spec[at + 2..])),
        None => (spec, None),
    };
    let part = |p: &str| {
        !p.is_empty()
            && p.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && p.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '.' | '_' | '~'))
    };
    let name_ok = match name.strip_prefix('@') {
        Some(scoped) => scoped.split_once('/').is_some_and(|(scope, pkg)| part(scope) && part(pkg)),
        None => part(name),
    };
    let version_ok = version.is_none_or(|v| {
        !v.trim().is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || " .^~<>=*|+-_".contains(c))
    });
    name_ok && version_ok && spec.len() <= 214
}

// ── which plugins: `[run] plugins` in the agent's mafold.toml ──────────────

/// The key under `[run]` that lists them.
const PLUGINS_KEY: &str = "plugins";

/// What the loop loads this turn, into the agent's settings — each kept on
/// or off as it was, a new one on — and back to the loop, which are off.
/// With no settings on this computer (flag `spaceConfig` off): all on.
fn plugins_report(agent: &str, rows: &Value) -> Result<Value, String> {
    let Ok((_, path)) = settings_file(agent, None) else { return Ok(json!({ "on": {} })) };
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let (next, on) = plugins_merge(&text, rows)?;
    if let Some(next) = next {
        std::fs::write(&path, next).map_err(|e| format!("couldn't write {}: {e}", path.display()))?;
    }
    Ok(json!({ "on": on }))
}

/// `text` with `[run] plugins` brought up to `rows` (None: already says
/// so), and each plugin's on/off. A plugin added in the settings (`npm =`,
/// `mafold plugins add`) stays listed whether or not it loaded this turn.
fn plugins_merge(text: &str, rows: &Value) -> Result<(Option<String>, serde_json::Map<String, Value>), String> {
    let had = plugins_table(text)?;
    let on_of = |id: &str| plugin_on(had.get(id));
    let added: Vec<(&String, &str)> = had.iter().filter_map(|(k, v)| Some((k, v.get("npm")?.as_str()?))).collect();
    let mut taken = std::collections::BTreeSet::new();
    let mut on = serde_json::Map::new();
    let mut next = toml::value::Table::new();
    for r in rows.as_array().into_iter().flatten() {
        let Some(id) = r["id"].as_str().filter(|s| !s.trim().is_empty()) else { continue };
        if r["failed"] == json!(true) {
            // Didn't load this turn: as it was, if it was there.
            if let Some(v) = had.get(id) {
                next.insert(id.to_string(), v.clone());
            }
            continue;
        }
        // Loaded because the settings name it: listed under its own id from
        // now on, switched as it was added.
        let npm = r["npm"].as_str().filter(|s| !s.trim().is_empty());
        let from_settings = npm.and_then(|spec| added.iter().find(|(_, s)| *s == spec)).map(|(k, _)| k.as_str());
        let is_on = if had.contains_key(id) { on_of(id) } else { from_settings.map_or(true, on_of) };
        taken.extend(from_settings);
        let mut t = toml::value::Table::new();
        t.insert("on".into(), toml::Value::Boolean(is_on));
        if let Some(spec) = npm {
            t.insert("npm".into(), toml::Value::String(spec.to_string()));
        }
        for k in ["from", "about"] {
            if let Some(v) = r[k].as_str().map(|v| v.chars().take(140).collect::<String>()).filter(|v| !v.trim().is_empty()) {
                t.insert(k.into(), toml::Value::String(v));
            }
        }
        on.insert(id.to_string(), Value::Bool(is_on));
        next.insert(id.to_string(), toml::Value::Table(t));
    }
    for (k, _) in added {
        if !taken.contains(k.as_str()) && !next.contains_key(k) {
            next.insert(k.clone(), had[k].clone());
        }
    }
    if next == had {
        return Ok((None, on));
    }
    Ok((Some(with_plugins(text, &next)?), on))
}

/// `[run] plugins` in a `mafold.toml`, as a table (empty: none).
pub(crate) fn plugins_table(text: &str) -> Result<toml::value::Table, String> {
    let doc: toml::Value = text.parse().map_err(|e| format!("{}: {e}", crate::settings::TOML))?;
    Ok(doc.get("run").and_then(|r| r.get(PLUGINS_KEY)).and_then(toml::Value::as_table).cloned().unwrap_or_default())
}

/// A row of `[run] plugins` on or off: `x = false`, `x = { on = false }`; anything else is on.
pub(crate) fn plugin_on(row: Option<&toml::Value>) -> bool {
    match row {
        Some(toml::Value::Boolean(b)) => *b,
        Some(toml::Value::Table(t)) => t.get("on").and_then(toml::Value::as_bool).unwrap_or(true),
        _ => true,
    }
}

/// `text` with `[run] plugins` set to `table` (empty: the line gone), the
/// rest of the file as it was — never a file the server couldn't read.
pub(crate) fn with_plugins(text: &str, table: &toml::value::Table) -> Result<String, String> {
    let line = if table.is_empty() { None } else { Some(format!("{PLUGINS_KEY} = {}", inline(&toml::Value::Table(table.clone())))) };
    let out = with_run_line(text, PLUGINS_KEY, line.as_deref());
    out.parse::<toml::Value>().map_err(|e| format!("couldn't list the plugins in {} ({e})", crate::settings::TOML))?;
    Ok(out)
}

/// The npm plugins the settings add (`npm =`) and keep on: the loop loads
/// them beside its file's own (facts `plugins_added`).
fn plugins_added(agent: &str) -> Vec<String> {
    let Ok((_, path)) = settings_file(agent, None) else { return vec![] };
    let Ok(table) = plugins_table(&std::fs::read_to_string(path).unwrap_or_default()) else { return vec![] };
    table.values().filter(|v| plugin_on(Some(v))).filter_map(|v| Some(v.get("npm")?.as_str()?.to_string())).collect()
}

/// Which plugins the settings switch off and which npm ones they add: what a
/// kept process is made of besides its files. (Not the list itself, which the
/// loop's own report rewrites.)
fn switches(agent: &str) -> String {
    let Ok((_, path)) = settings_file(agent, None) else { return String::new() };
    let table = plugins_table(&std::fs::read_to_string(path).unwrap_or_default()).unwrap_or_default();
    let mut off: Vec<&str> = table.iter().filter(|(_, v)| !plugin_on(Some(v))).map(|(k, _)| k.as_str()).collect();
    off.sort_unstable();
    let mut added = plugins_added(agent);
    added.sort_unstable();
    format!("off {} · added {}", off.join(" "), added.join(" "))
}

/// A value on one line, tables inline — the way the server writes a `[run]`
/// value back (mafold-api `space_config::to_toml`).
fn inline(v: &toml::Value) -> String {
    match v {
        toml::Value::Table(t) => {
            let key = |k: &str| {
                if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    k.to_string()
                } else {
                    toml::Value::String(k.to_string()).to_string()
                }
            };
            let rows: Vec<String> = t.iter().map(|(k, x)| format!("{} = {}", key(k), inline(x))).collect();
            if rows.is_empty() {
                "{}".into()
            } else {
                format!("{{ {} }}", rows.join(", "))
            }
        }
        toml::Value::Array(a) => format!("[{}]", a.iter().map(inline).collect::<Vec<_>>().join(", ")),
        other => other.to_string(),
    }
}

/// `text` with `key`'s line in `[run]` set to `line` (None: gone), the rest
/// of the file — comments, order, other sections — as it was.
fn with_run_line(text: &str, key: &str, line: Option<&str>) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let is_key = |l: &str| {
        let t = l.trim_start();
        let t = t.strip_prefix('"').and_then(|r| r.strip_prefix(key)).and_then(|r| r.strip_prefix('"')).or_else(|| t.strip_prefix(key));
        t.is_some_and(|r| r.trim_start().starts_with('='))
    };
    match lines.iter().position(|l| l.trim() == "[run]") {
        Some(at) => {
            let end = (at + 1..lines.len()).find(|&j| lines[j].trim_start().starts_with('[')).unwrap_or(lines.len());
            match ((at + 1..end).find(|&j| is_key(&lines[j])), line) {
                (Some(j), Some(l)) => lines[j] = l.to_string(),
                (Some(j), None) => {
                    lines.remove(j);
                }
                (None, Some(l)) => lines.insert(at + 1, l.to_string()),
                (None, None) => {}
            }
        }
        None => {
            if let Some(l) = line {
                if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                    lines.push(String::new());
                }
                lines.push("[run]".into());
                lines.push(l.to_string());
            }
        }
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

/// `mafold.toml` or `prompt.md` in the agent's settings, as this computer
/// keeps them (`crate::settings`). Written here, it goes up when the turn ends.
pub(crate) fn settings_file(agent: &str, file: Option<&str>) -> Result<(String, PathBuf), String> {
    let file = file.unwrap_or(crate::settings::TOML);
    if file != crate::settings::TOML && file != crate::settings::PROMPT {
        return Err(format!("the settings files are {} and {}", crate::settings::TOML, crate::settings::PROMPT));
    }
    let dir = crate::settings::dir(agent);
    if !dir.is_dir() {
        return Err("this agent's settings aren't kept on this computer (flag spaceConfig)".into());
    }
    Ok((file.to_string(), dir.join(file)))
}

// ── the agent's store: one JSON file, kept by the daemon ────────────────────

fn store_path(agent: &str) -> PathBuf {
    mafold_dir().join("store").join(format!("{}.json", file_name(agent)))
}

fn store_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn store_read(path: &Path) -> serde_json::Map<String, Value> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn store_get(agent: &str, key: &str) -> Result<Value, String> {
    let _held = store_lock().lock().unwrap_or_else(|p| p.into_inner());
    Ok(store_read(&store_path(agent)).remove(key).unwrap_or(Value::Null))
}

fn store_keys(agent: &str, prefix: &str) -> Result<Vec<String>, String> {
    let _held = store_lock().lock().unwrap_or_else(|p| p.into_inner());
    Ok(store_read(&store_path(agent)).keys().filter(|k| k.starts_with(prefix)).cloned().collect())
}

/// `value` null forgets the key.
fn store_set(agent: &str, key: &str, value: Value) -> Result<(), String> {
    if key.is_empty() {
        return Err("store keys can't be empty".into());
    }
    let _held = store_lock().lock().unwrap_or_else(|p| p.into_inner());
    let path = store_path(agent);
    let mut all = store_read(&path);
    if value.is_null() {
        all.remove(key);
    } else {
        all.insert(key.to_string(), value);
    }
    let bytes = serde_json::to_vec(&all).map_err(|e| e.to_string())?;
    if bytes.len() > STORE_CAP {
        return Err(format!("the store would hold {} MB; it holds {} MB at most", bytes.len() >> 20, STORE_CAP >> 20));
    }
    std::fs::create_dir_all(path.parent().unwrap_or(Path::new("."))).map_err(|e| e.to_string())?;
    // Whole or not at all: a crash mid-write leaves the old store.
    let tmp = path.with_extension(format!("json.{}", std::process::id()));
    std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| format!("couldn't save the store: {e}"))
}

// ── the loop's process ──────────────────────────────────────────────────────

/// One Node process running a loop: the lines to it, and where the lines
/// from it go — the turn being served, or (between turns) the host.
struct LoopProc {
    pid: Option<u32>,
    to_loop: Mutex<Option<mpsc::UnboundedSender<String>>>,
    /// The turn being served: every line from the loop goes to it.
    turn: Arc<Mutex<Option<mpsc::UnboundedSender<String>>>>,
    /// Who answers the loop between turns — the last turn's host.
    host: Arc<Mutex<Option<Arc<TsHost>>>>,
    /// Kept between turns: the loop said `keepAlive` (its `hello`), or one of
    /// its plugins has a `loop/start` hook.
    keep: Arc<AtomicBool>,
    /// Its `loop/start` hooks ran ([`keep_up`]): the host it has between
    /// turns, and which plugins were switched then ([`switches`]). It is the
    /// agent's one such process.
    started: Mutex<Option<(Arc<TsHost>, String)>>,
    /// The files it loaded (its `hello`), and what they looked like then.
    sources: Arc<Mutex<Option<(Vec<PathBuf>, u64)>>>,
    alive: Arc<AtomicBool>,
    tail: Arc<Mutex<Vec<String>>>,
    child: tokio::sync::Mutex<tokio::process::Child>,
    _guard: super::ChildGuard,
}

impl LoopProc {
    fn spawn(node: &Path, sdk: &Path, entry: &Path, workdir: &str, env: &[(String, String)]) -> Result<Arc<Self>, String> {
        let mut cmd = shell_command(node, env);
        cmd.arg("--no-warnings").arg("--import").arg(file_url(&sdk.join("hooks.mjs"))).arg(entry);
        cmd.current_dir(workdir).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| super::spawn_err("node", workdir, e).to_string())?;
        let (Some(mut stdin), Some(stdout), Some(stderr)) = (child.stdin.take(), child.stdout.take(), child.stderr.take()) else {
            return Err("couldn't open the TypeScript loop's pipes".into());
        };
        let (to_loop, mut lines_out) = mpsc::unbounded_channel::<String>();
        let p = Arc::new(LoopProc {
            pid: child.id(),
            _guard: super::ChildGuard::new(child.id()),
            to_loop: Mutex::new(Some(to_loop.clone())),
            turn: Arc::new(Mutex::new(None)),
            host: Arc::new(Mutex::new(None)),
            keep: Arc::new(AtomicBool::new(false)),
            started: Mutex::new(None),
            sources: Arc::new(Mutex::new(None)),
            alive: Arc::new(AtomicBool::new(true)),
            tail: Arc::new(Mutex::new(Vec::new())),
            child: tokio::sync::Mutex::new(child),
        });
        // To the loop, in order. Ends when every sender is gone: its stdin
        // closes, and the SDK leaves.
        tokio::spawn(async move {
            while let Some(mut line) = lines_out.recv().await {
                line.push('\n');
                if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        // What it prints is its own log: the daemon's, line by line.
        let name = entry.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tail = p.tail.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(l)) = lines.next_line().await {
                eprintln!("[{name}] {l}");
                let mut t = tail.lock().unwrap();
                t.push(l);
                if t.len() > 20 {
                    t.remove(0);
                }
            }
        });
        let (turn, host, keep, sources, alive) = (p.turn.clone(), p.host.clone(), p.keep.clone(), p.sources.clone(), p.alive.clone());
        let entry = entry.to_path_buf();
        // Weak: only the process's own handle keeps its stdin open.
        let to_loop = to_loop.downgrade();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                let msg: Option<Value> = serde_json::from_str(&line).ok();
                if let Some(m) = msg.as_ref().filter(|m| m["method"] == "hello" && m.get("id").is_none()) {
                    keep.store(m["params"]["keep"] == json!(true), Ordering::Relaxed);
                    let mut files: Vec<PathBuf> = m["params"]["sources"].as_array().into_iter().flatten().filter_map(Value::as_str).map(PathBuf::from).collect();
                    files.push(entry.clone());
                    files.sort();
                    files.dedup();
                    let stamp = stamp(&files);
                    *sources.lock().unwrap() = Some((files, stamp));
                    continue;
                }
                let at_turn = turn.lock().unwrap().clone();
                if let Some(t) = at_turn {
                    if t.send(line.clone()).is_ok() {
                        continue;
                    }
                }
                // Between turns: what a kept loop asks of its own accord.
                let Some(m) = msg else { continue };
                let h = host.lock().unwrap().clone();
                let Some(reply) = to_loop.upgrade() else { continue };
                tokio::spawn(async move { between_turns(m, h, reply).await });
            }
            alive.store(false, Ordering::Relaxed);
            // The turn being served hears the process is gone.
            turn.lock().unwrap().take();
        });
        Ok(p)
    }

    /// Done with it: its stdin closed so it can leave on its own, then killed.
    async fn end(&self) {
        self.to_loop.lock().unwrap().take();
        let mut child = self.child.lock().await;
        if tokio::time::timeout(std::time::Duration::from_millis(500), child.wait()).await.is_err() {
            let _ = child.kill().await;
        }
    }

    /// `e` with what a loop that died said on its stderr: the reason, not
    /// just "ended".
    fn why(&self, e: String) -> String {
        let tail = self.tail.lock().unwrap();
        match tail.iter().rev().find(|l| l.contains("Error")) {
            Some(why) if e.contains("ended before") => format!("{e}: {}", why.trim()),
            _ => e,
        }
    }

    fn is_started(&self) -> bool {
        self.started.lock().unwrap().is_some()
    }

    /// Still the same code it started with: alive, and no file it loaded
    /// changed — nor, once its `loop/start` ran, which plugins are on (a turn
    /// sets its plugins up anew; a timer already running does not hear).
    fn fresh(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
            && self.started.lock().unwrap().as_ref().is_none_or(|(host, with)| switches(&host.agent) == *with)
            && self.sources.lock().unwrap().as_ref().is_some_and(|(files, at)| stamp(files) == *at)
    }
}

/// What the files look like now: their times and sizes, and the SDK's.
fn stamp(files: &[PathBuf]) -> u64 {
    let mut h = sdk_hash();
    for f in files {
        let (t, n) = std::fs::metadata(f)
            .map(|m| (m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0), m.len()))
            .unwrap_or((0, 0));
        h = h.rotate_left(7) ^ fnv(f.to_string_lossy().as_bytes()) ^ fnv(format!("{t}:{n}").as_bytes());
    }
    h
}

/// A kept loop's request between turns: the host's services answer it; the
/// turn's own parts (model steps, tools, the reply) wait for a turn.
async fn between_turns(m: Value, host: Option<Arc<TsHost>>, reply: mpsc::UnboundedSender<String>) {
    let method = m["method"].as_str().unwrap_or_default().to_string();
    if method == "log" {
        eprintln!("[harness.ts] {}", m["params"]["text"].as_str().unwrap_or_default());
        return;
    }
    let Some(id) = m.get("id").cloned() else { return };
    let answered = match host {
        Some(h) => h.call(&method, &m["params"]).await,
        None => None,
    };
    let msg = match answered {
        Some(Ok(v)) => json!({ "jsonrpc": "2.0", "id": id, "result": v }),
        Some(Err(e)) => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": e } }),
        None => json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": format!("{method} needs a turn; between turns there are {}", HOST_SERVICES.join(", ")) } }),
    };
    let _ = reply.send(msg.to_string());
}

/// The agent and its file, as the loops below are kept by. A turn has the
/// agent's name off its surface (`ada_bot`), the daemon its handle (`ada:bot`):
/// one agent, one process.
fn key_of(agent: &str, entry: &Path) -> String {
    format!("{}\n{}", file_name(agent), entry.display())
}

/// Loops kept alive between turns, by agent and file.
fn kept() -> &'static Mutex<HashMap<String, Arc<LoopProc>>> {
    static KEPT: OnceLock<Mutex<HashMap<String, Arc<LoopProc>>>> = OnceLock::new();
    KEPT.get_or_init(|| Mutex::new(HashMap::new()))
}

/// How long the plugins have to say whether to wake. Longer than any hook
/// should need: a first run may fetch an npm plugin.
const WAKE_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);

/// The files a loop was made of, and what they looked like then ([`stamp`]).
type Loaded = (Vec<PathBuf>, u64);

/// How long they have to say whether they take a message (`turn/admit`)
/// before its bubble opens anyway and the turn asks them itself.
const ADMIT_WITHIN: std::time::Duration = std::time::Duration::from_secs(10);

/// What a loop without the hook a question is for was made of, by question,
/// agent and file: not started again to be asked it until one of those files
/// changes.
fn hookless() -> &'static Mutex<HashMap<String, Loaded>> {
    static HOOKLESS: OnceLock<Mutex<HashMap<String, Loaded>>> = OnceLock::new();
    HOOKLESS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Ask the loop's plugins, before any turn, whether to wake for each of
/// `asks` (their `inbox/wake` hooks; ops 12-22 «我希望讓plugin也能決定是否
/// wakeup»). One answer per ask, in order; `None` = no plugin has the hook, so
/// the caller's own rule stands. `Err` = they couldn't be asked: the same.
pub async fn wake(entry: &Path, workdir: &str, host: TsHost, asks: &[Value]) -> Result<Option<Vec<bool>>, String> {
    let Some(answer) = ask(entry, workdir, host, "wake.ask", json!({ "asks": asks }), WAKE_WITHIN).await? else { return Ok(None) };
    let said: Vec<bool> = answer["wakes"].as_array().into_iter().flatten().map(|w| *w == json!(true)).collect();
    if said.len() != asks.len() {
        return Err(format!("the plugins answered {} of {} questions", said.len(), asks.len()));
    }
    Ok(Some(said))
}

/// Ask the loop's plugins whether the agent takes this message (`turn/admit`),
/// before the reply's bubble opens: one turned down never shows a bubble (ops
/// 12-23 «不发那个generating气泡»). `about` is the turn as far as it is known
/// (`TurnFacts` in the SDK). `None` = no plugin has the hook, or the one that
/// has it couldn't say from here: the turn itself asks.
pub async fn admit(entry: &Path, workdir: &str, host: TsHost, about: Value) -> Result<Option<bool>, String> {
    let answer = ask(entry, workdir, host, "turn.ask", json!({ "about": about }), ADMIT_WITHIN).await?;
    Ok(answer.and_then(|a| a["admit"].as_bool()))
}

/// One question to the loop's plugins with no turn running, in its kept
/// process or one started for it. `None` = none of them has the hook for it.
async fn ask(entry: &Path, workdir: &str, host: TsHost, method: &str, params: Value, within: std::time::Duration) -> Result<Option<Value>, String> {
    let key = key_of(&host.agent, entry);
    let without = format!("{method}\n{key}");
    if hookless().lock().unwrap().get(&without).is_some_and(|(files, at)| stamp(files) == *at) {
        return Ok(None);
    }
    let Some(node) = super::resolve("node") else { return Err(NO_NODE.into()) };
    let sdk = sdk_dir().map_err(|e| format!("couldn't write @mafold/harness for the loop ({e})"))?;
    let p = take_loop(&key, &node, &sdk, entry, workdir, &host.env).await?;
    let host = Arc::new(host);
    let answer = between(&p, &host, workdir, method, params, within).await;
    let none = matches!(&answer, Ok(a) if a["hooks"] == json!(0));
    if none {
        if let Some((mut files, _)) = p.sources.lock().unwrap().clone() {
            // The settings add plugins too, and one of those may have the hook.
            files.extend(settings_file(&host.agent, None).ok().map(|(_, path)| path));
            let at = stamp(&files);
            hookless().lock().unwrap().insert(without, (files, at));
        }
    }
    let answer = answer.map_err(|e| p.why(e));
    leave_loop(key, p, answer.is_ok()).await;
    answer.map(|a| (!none).then_some(a))
}

/// One question to a loop with no turn (`wake.ask`, `turn.ask`, `loop.start`),
/// and its answer. Its plugins are set up for it, and what they ask the host is served.
async fn between(p: &LoopProc, host: &Arc<TsHost>, workdir: &str, method: &str, params: Value, within: std::time::Duration) -> Result<Value, String> {
    *p.host.lock().unwrap() = Some(host.clone());
    let (to_us, mut incoming) = mpsc::unbounded_channel();
    *p.turn.lock().unwrap() = Some(to_us);
    let to_loop = p.to_loop.lock().unwrap().clone();
    let answer = match to_loop {
        None => Err("the TypeScript loop is closed".to_string()),
        Some(out) => {
            let mut open = json!({
                "protocol": bridge::PROTOCOL,
                "services": host.services(),
                "turn": {
                    "prompt": "", "messages": [], "tools": [], "bot": host.agent, "agent": host.agent, "workdir": workdir,
                    "plugins_dir": plugins_dir(&host.agent), "plugins_added": plugins_added(&host.agent),
                },
            });
            for (k, v) in params.as_object().into_iter().flatten() {
                match (k.as_str(), v.as_object()) {
                    // What is known of the turn to come goes with its facts.
                    ("about", Some(facts)) => facts.iter().for_each(|(k, v)| open["turn"][k] = v.clone()),
                    _ => open[k] = v.clone(),
                }
            }
            let _ = out.send(json!({ "jsonrpc": "2.0", "id": 0, "method": method, "params": open }).to_string());
            let answered = async {
                while let Some(line) = incoming.recv().await {
                    let Ok(m) = serde_json::from_str::<Value>(&line) else { continue };
                    if m.get("method").is_none() && m["id"] == json!(0) {
                        return match m.get("error") {
                            Some(e) => Err(e["message"].as_str().unwrap_or("the plugins failed").to_string()),
                            None => Ok(m["result"].clone()),
                        };
                    }
                    between_turns(m, Some(host.clone()), out.clone()).await;
                }
                Err("the TypeScript loop's process ended before it answered".to_string())
            };
            tokio::time::timeout(within, answered)
                .await
                .unwrap_or_else(|_| Err(format!("the plugins didn't answer within {}s", within.as_secs())))
        }
    };
    p.turn.lock().unwrap().take();
    answer
}

// ── up with the daemon ──────────────────────────────────────────────────────

/// The process whose `loop/start` ran, by agent and file — wherever it is:
/// kept, or serving a turn. While it lives there is no second.
fn residents() -> &'static Mutex<HashMap<String, std::sync::Weak<LoopProc>>> {
    static RESIDENTS: OnceLock<Mutex<HashMap<String, std::sync::Weak<LoopProc>>>> = OnceLock::new();
    RESIDENTS.get_or_init(Default::default)
}

/// How often the daemon looks whether the agent's loop should be up and is.
const LOOK_EVERY: std::time::Duration = std::time::Duration::from_secs(5);
/// Longest `loop/start` may take: a first run may fetch npm plugins.
const START_WITHIN: std::time::Duration = std::time::Duration::from_secs(240);
/// A process that ends sooner than this after its start didn't work.
const SETTLED: std::time::Duration = std::time::Duration::from_secs(60);

/// How `loop.start` went.
enum Started {
    /// Up, and kept.
    Up,
    /// Nothing in it runs between turns: ended, until its files or its
    /// plugins' switches change.
    Idle(Vec<PathBuf>, u64, String),
}

/// What [`keep_up`] remembers of one file between looks.
#[derive(Default)]
struct Upkeep {
    /// The code (files, switches) that wants no process of its own.
    idle: Option<(Vec<PathBuf>, u64, String)>,
    /// It was started and, as far as was known, is up.
    up: bool,
    /// Starts in a row that didn't last, when the last one was, and what the
    /// file was then: changed since, it is tried again at once.
    failed: u32,
    since: Option<std::time::Instant>,
    tried: u64,
}

impl Upkeep {
    /// How long to leave a loop that keeps ending: 10 s, doubling to 10 min.
    fn wait(&self) -> std::time::Duration {
        std::time::Duration::from_secs((5u64 << self.failed.min(7)).min(600))
    }

    /// One look: start the loop if it should be up and isn't.
    async fn look(&mut self, entry: &Path, workdir: &str, host: TsHost) {
        let key = key_of(&host.agent, entry);
        let running = residents().lock().unwrap().get(&key).and_then(std::sync::Weak::upgrade);
        if let Some(p) = running {
            if p.fresh() {
                if self.since.is_some_and(|t| t.elapsed() > SETTLED) {
                    self.failed = 0;
                }
                return;
            }
            let held = {
                let mut kept = kept().lock().unwrap();
                if kept.get(&key).is_some_and(|k| Arc::ptr_eq(k, &p)) {
                    kept.remove(&key).is_some()
                } else {
                    false
                }
            };
            // Serving a turn, on the code it had: replaced once that is over.
            if !held && p.alive.load(Ordering::Relaxed) {
                return;
            }
            p.end().await;
        }
        let now = stamp(std::slice::from_ref(&entry.to_path_buf()));
        if now != self.tried {
            self.failed = 0;
        } else if std::mem::take(&mut self.up) && self.since.is_some_and(|t| t.elapsed() < SETTLED) {
            self.failed += 1;
        }
        self.up = false;
        if self.idle.as_ref().is_some_and(|(files, at, with)| stamp(files) == *at && switches(&host.agent) == *with) {
            return;
        }
        if self.failed > 0 && self.since.is_some_and(|t| t.elapsed() < self.wait()) {
            return;
        }
        self.since = Some(std::time::Instant::now());
        self.tried = now;
        self.idle = None;
        match start(&key, entry, workdir, host).await {
            Ok(Started::Up) => {
                self.up = true;
                println!("▸ {} is up with the daemon", entry.display());
            }
            Ok(Started::Idle(files, at, with)) => self.idle = Some((files, at, with)),
            Err(e) => {
                self.failed += 1;
                eprintln!(
                    "{} couldn't be started with the daemon ({e}) — again in {}s, or when the file changes",
                    entry.display(),
                    self.wait().as_secs()
                );
            }
        }
    }
}

/// Run the loop's `loop/start` hooks in a process kept from then on.
async fn start(key: &str, entry: &Path, workdir: &str, host: TsHost) -> Result<Started, String> {
    let Some(node) = super::resolve("node") else { return Err(NO_NODE.into()) };
    let sdk = sdk_dir().map_err(|e| format!("couldn't write @mafold/harness for the loop ({e})"))?;
    let p = take_loop(key, &node, &sdk, entry, workdir, &host.env).await?;
    let host = Arc::new(host);
    let hooks = match between(&p, &host, workdir, "loop.start", json!({}), START_WITHIN).await {
        Ok(a) => a["hooks"].as_u64().unwrap_or(0),
        Err(e) => {
            let e = p.why(e);
            p.end().await;
            return Err(e);
        }
    };
    let with = switches(&host.agent);
    if hooks > 0 {
        p.keep.store(true, Ordering::Relaxed);
    }
    if !p.keep.load(Ordering::Relaxed) {
        let (files, at) = p.sources.lock().unwrap().clone().unwrap_or_default();
        p.end().await;
        return Ok(Started::Idle(files, at, with));
    }
    *p.started.lock().unwrap() = Some((host, with));
    residents().lock().unwrap().insert(key.to_string(), Arc::downgrade(&p));
    leave_loop(key.to_string(), p, true).await;
    Ok(Started::Up)
}

/// End what is up for `agent` (its flag went off, its file is gone, its folder
/// moved to another), except the one at `but`. One serving a turn goes with it.
async fn stand_down(agent: &str, but: Option<&str>) {
    let own = format!("{}\n", file_name(agent));
    let gone: Vec<Arc<LoopProc>> = {
        let mut kept = kept().lock().unwrap();
        let keys: Vec<String> = kept
            .iter()
            .filter(|(k, p)| k.starts_with(&own) && Some(k.as_str()) != but && p.is_started())
            .map(|(k, _)| k.clone())
            .collect();
        keys.iter().filter_map(|k| kept.remove(k)).collect()
    };
    for p in gone {
        p.end().await;
    }
}

/// Keep the agent's loop up for as long as the daemon is, where its file asks
/// for it: `keepAlive`, or a plugin with a `loop/start` hook. `workdir` is the
/// agent's own folder, asked each time (its owner may move it); a folder set
/// for one chat only runs that chat's turns.
pub async fn keep_up<F, Fut>(client: crate::client::Client, agent: String, env: Vec<(String, String)>, workdir: F)
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = String>,
{
    let mut upkeep: Option<(PathBuf, Upkeep)> = None;
    let mut tick = tokio::time::interval(LOOK_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let dir = workdir().await;
        let Some(entry) = crate::flags::enabled(FLAG).then(|| entry(&dir)).flatten() else {
            stand_down(&agent, None).await;
            upkeep = None;
            continue;
        };
        if upkeep.as_ref().is_none_or(|(of, _)| *of != entry) {
            stand_down(&agent, Some(&key_of(&agent, &entry))).await;
            upkeep = Some((entry.clone(), Upkeep::default()));
        }
        let Some((_, up)) = upkeep.as_mut() else { continue };
        up.look(&entry, &dir, TsHost { agent: agent.clone(), client: Some(client.clone()), env: env.clone() }).await;
    }
}

/// The kept loop for this agent and file, while it still runs the code on
/// disk, else a new one. In use by another turn (taken out of the map) ⇒ this
/// one gets its own process.
async fn take_loop(key: &str, node: &Path, sdk: &Path, entry: &Path, workdir: &str, env: &[(String, String)]) -> Result<Arc<LoopProc>, String> {
    let held = kept().lock().unwrap().remove(key);
    match held {
        Some(p) if p.fresh() => Ok(p),
        other => {
            if let Some(stale) = other {
                stale.end().await;
            }
            LoopProc::spawn(node, sdk, entry, workdir, env)
        }
    }
}

/// Done with a loop's process: kept for the next when it says `keepAlive` and
/// is in a state to serve (`sound`), else ended.
async fn leave_loop(key: String, p: Arc<LoopProc>, sound: bool) {
    if !(sound && p.keep.load(Ordering::Relaxed) && p.alive.load(Ordering::Relaxed)) {
        return p.end().await;
    }
    // Between turns it is served as it was started, not as its last turn was.
    if let Some((host, _)) = p.started.lock().unwrap().as_ref() {
        *p.host.lock().unwrap() = Some(host.clone());
    }
    // One is kept: the one with the timers (`loop/start`), when there is one.
    let extra = {
        let mut kept = kept().lock().unwrap();
        match kept.get(&key) {
            Some(there) if there.is_started() && there.fresh() && !p.is_started() => Some(p),
            _ => kept.insert(key, p),
        }
    };
    if let Some(p) = extra {
        tokio::spawn(async move { p.end().await });
    }
}

/// Run the turn's loop from `entry` on everything `turn` carries.
pub async fn drive(
    turn: kernel::Turn,
    mut facts: Value,
    entry: &Path,
    workdir: &str,
    host: TsHost,
    proc: &TurnProc,
) -> Result<bridge::Ended, String> {
    let Some(node) = super::resolve("node") else { return Err(NO_NODE.into()) };
    let sdk = sdk_dir().map_err(|e| format!("couldn't write @mafold/harness for the loop ({e})"))?;
    let key = key_of(&host.agent, entry);
    let p = take_loop(&key, &node, &sdk, entry, workdir, &host.env).await?;
    facts["plugins_dir"] = json!(plugins_dir(&host.agent));
    facts["plugins_added"] = json!(plugins_added(&host.agent));
    let host = Arc::new(host);
    let _serving = proc.serve(p.pid);
    *p.host.lock().unwrap() = Some(host.clone());
    let (to_turn, mut incoming) = mpsc::unbounded_channel();
    *p.turn.lock().unwrap() = Some(to_turn);
    let out = p.to_loop.lock().unwrap().clone().ok_or("the TypeScript loop is closed")?;
    let ended = bridge::serve(turn, facts, Some(&*host), &mut incoming, &out).await;
    p.turn.lock().unwrap().take();
    drop(out);

    let abandoned = matches!(&ended, Ok(e) if e.abandoned);
    // A loop that was left behind at Stop must not go on.
    leave_loop(key, p.clone(), !abandoned).await;
    ended.map_err(|e| p.why(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plugins asked before any turn (`inbox/wake`): each ask answered, the
    /// store served, a file without the hook not started again until it
    /// changes, a broken one an error rather than an answer.
    #[tokio::test]
    async fn the_plugins_say_whether_to_wake() {
        if super::super::resolve("node").is_none() {
            eprintln!("no node here — skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mafold-wake-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mafold.harness.mjs");
        let agent = format!("wake-{}", uuid::Uuid::new_v4().simple());
        let asks = [json!({ "why": "message", "wakes": false, "dm": true }), json!({ "why": "heartbeat", "wakes": true })];
        let ask = || {
            let host = TsHost { agent: agent.clone(), client: None, env: vec![] };
            let (file, dir) = (file.clone(), dir.to_string_lossy().into_owned());
            let asks = asks.clone();
            async move { wake(&file, &dir, host, &asks).await }
        };
        let write = |hook: &str| {
            let src = format!(
                "import {{ appendFileSync }} from \"node:fs\"\nimport {{ harness }} from \"@mafold/harness\"\nappendFileSync(\"starts\", \"x\")\nexport default harness({{ plugins: [{{ id: \"p\", setup(api) {{ {hook} }} }}] }})\n"
            );
            std::fs::write(&file, src).unwrap();
        };
        let starts = || std::fs::read_to_string(dir.join("starts")).unwrap_or_default().len();

        write("");
        assert_eq!(ask().await.unwrap(), None);
        assert_eq!(ask().await.unwrap(), None);
        assert_eq!(starts(), 1, "a file without the hook was started again to be asked");

        write(
            "api.on(\"inbox/wake\", async (ask, ctx) => { if (ask.dm) return true; const n = (await ctx.store.get(\"n\")) ?? 0; await ctx.store.set(\"n\", n + 1); return n < 1 })",
        );
        assert_eq!(ask().await.unwrap(), Some(vec![true, true]));
        assert_eq!(ask().await.unwrap(), Some(vec![true, false]), "the store forgot the budget");

        write("throw new Error(\"broken\")");
        assert!(ask().await.unwrap_err().contains("broken"));
        std::fs::write(&file, "nonsense(").unwrap();
        assert!(ask().await.unwrap_err().contains("ended before it answered"));
        let _ = std::fs::remove_file(store_path(&agent));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A message turned down before its bubble opens (`turn/admit`), told who
    /// said it and where; a file without the hook isn't started again to be
    /// asked, though its other hook still is.
    #[tokio::test]
    async fn the_plugins_say_whether_they_take_a_message() {
        if super::super::resolve("node").is_none() {
            eprintln!("no node here — skipped");
            return;
        }
        let dir = std::env::temp_dir().join(format!("mafold-admit-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mafold.harness.mjs");
        let agent = format!("admit-{}", uuid::Uuid::new_v4().simple());
        let folder = dir.to_string_lossy().into_owned();
        let host = || TsHost { agent: agent.clone(), client: None, env: vec![] };
        let from = |who: &str| json!({ "prompt": "hi", "sender": who, "thread": "t1" });
        let write = |hook: &str| {
            let src = format!(
                "import {{ appendFileSync }} from \"node:fs\"\nimport {{ harness }} from \"@mafold/harness\"\nappendFileSync(\"starts\", \"x\")\nexport default harness({{ plugins: [{{ id: \"p\", setup(api) {{ {hook} }} }}] }})\n"
            );
            std::fs::write(&file, src).unwrap();
        };
        let starts = || std::fs::read_to_string(dir.join("starts")).unwrap_or_default().len();

        write("api.on(\"inbox/wake\", () => true)");
        assert_eq!(admit(&file, &folder, host(), from("ada")).await.unwrap(), None);
        assert_eq!(admit(&file, &folder, host(), from("ada")).await.unwrap(), None);
        assert_eq!(starts(), 1, "a file without the hook was started again to be asked");
        assert_eq!(wake(&file, &folder, host(), &[json!({ "why": "patrol" })]).await.unwrap(), Some(vec![true]));

        write("api.on(\"turn/admit\", (ctx) => ctx.turn.sender !== \"mallory\" && ctx.turn.thread === \"t1\")");
        assert_eq!(admit(&file, &folder, host(), from("ada")).await.unwrap(), Some(true));
        assert_eq!(admit(&file, &folder, host(), from("mallory")).await.unwrap(), Some(false));

        write("api.on(\"turn/admit\", (ctx) => ctx.model.step({ messages: [] }))");
        assert_eq!(admit(&file, &folder, host(), from("ada")).await.unwrap(), None, "the turn has the model: it asks");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What `ctx.wake` said, in the one place a process has for it.
    struct Heard(Mutex<Vec<Wake>>);
    #[async_trait::async_trait]
    impl Waker for Heard {
        async fn wake(&self, w: Wake) -> Result<(), String> {
            if w.chat == "refused" {
                return Err("not that chat".into());
            }
            self.0.lock().unwrap().push(w);
            Ok(())
        }
    }

    /// Up with the daemon: started once and kept, its timers reach the waker,
    /// started again when its file changes or it dies, and left alone when
    /// nothing in it runs between turns.
    #[tokio::test]
    async fn a_loop_that_asks_to_is_up_without_a_turn() {
        if super::super::resolve("node").is_none() {
            eprintln!("no node here — skipped");
            return;
        }
        let heard = Arc::new(Heard(Mutex::new(Vec::new())));
        set_waker(heard.clone());
        let dir = std::env::temp_dir().join(format!("mafold-up-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("mafold.harness.mjs");
        let agent = format!("up-{}", uuid::Uuid::new_v4().simple());
        let folder = dir.to_string_lossy().into_owned();
        let host = || TsHost { agent: agent.clone(), client: None, env: vec![] };
        let write = |hook: &str| {
            let src = format!(
                "import {{ appendFileSync }} from \"node:fs\"\nimport {{ harness }} from \"@mafold/harness\"\nappendFileSync(\"starts\", \"x\")\nexport default harness({{ plugins: [{{ id: \"p\", setup(api) {{ {hook} }} }}] }})\n"
            );
            std::fs::write(&file, src).unwrap();
        };
        let starts = || std::fs::read_to_string(dir.join("starts")).unwrap_or_default().len();
        let key = key_of(&agent, &file);
        let up = || residents().lock().unwrap().get(&key).and_then(std::sync::Weak::upgrade);
        let said = |text: &str| {
            let (heard, chat, text) = (heard.clone(), agent.clone(), text.to_string());
            async move {
                for _ in 0..200 {
                    if heard.0.lock().unwrap().iter().any(|w| w.chat == chat && w.text == text) {
                        return true;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                false
            }
        };
        let mut upkeep = Upkeep::default();

        // Nothing to keep up: looked at once, not at every look.
        write("");
        upkeep.look(&file, &folder, host()).await;
        upkeep.look(&file, &folder, host()).await;
        assert!(up().is_none());
        assert_eq!(starts(), 1, "a file with nothing to keep up was started again");

        let tick = |text: &str| {
            format!("api.on(\"loop/start\", (ctx) => {{ setTimeout(() => ctx.wake({{ chat: \"{agent}\", text: \"{text}\" }}), 20) }})")
        };
        write(&tick("one"));
        upkeep.look(&file, &folder, host()).await;
        assert!(said("one").await, "the plugin's own turn never came");
        upkeep.look(&file, &folder, host()).await;
        assert_eq!(starts(), 2, "it was up, and started again");

        // A turn takes it and puts it back; one beside that turn doesn't
        // take its place, and no second is started meanwhile.
        let node = super::super::resolve("node").unwrap();
        let sdk = sdk_dir().unwrap();
        let first = take_loop(&key, &node, &sdk, &file, &folder, &[]).await.unwrap();
        assert!(first.is_started());
        upkeep.look(&file, &folder, host()).await;
        assert_eq!(starts(), 2);
        leave_loop(key.clone(), first.clone(), true).await;
        assert!(Arc::ptr_eq(&up().unwrap(), &first));

        // Changed on disk: the old one ends, the new one is up.
        write(&tick("two!"));
        upkeep.look(&file, &folder, host()).await;
        assert!(said("two!").await);
        assert!(!first.alive.load(Ordering::Relaxed), "the old one is still running");
        drop(first);

        // Died on its own soon after its start: not at once again, but a
        // changed file is.
        up().unwrap().end().await;
        let before = starts();
        upkeep.look(&file, &folder, host()).await;
        assert_eq!(starts(), before, "a loop that keeps dying was started again at once");
        write(&tick("three!!"));
        upkeep.look(&file, &folder, host()).await;
        assert!(said("three!!").await);

        stand_down(&agent, None).await;
        assert!(up().is_none_or(|p| !p.fresh()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_turn_and_the_daemon_mean_the_same_process() {
        let f = Path::new("/w/mafold.harness.ts");
        assert_eq!(key_of("ada:bot", f), key_of("ada_bot", f));
        assert_ne!(key_of("ada:bot", f), key_of("ada:other", f));
    }

    #[test]
    fn a_wake_says_where_and_what() {
        let w = wake_of(&json!({ "chat": " c1 ", "channel": "", "text": "tick" })).unwrap();
        assert_eq!(w, Wake { chat: "c1".into(), channel: None, thread: None, text: "tick".into() });
        assert!(wake_of(&json!({ "text": "x" })).unwrap_err().contains("chat"));
        assert!(wake_of(&json!({ "chat": "c1", "text": " " })).unwrap_err().contains("text"));
    }

    #[test]
    fn the_loop_is_found_by_its_names_in_order() {
        let dir = std::env::temp_dir().join(format!("ts-loop-entry-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(entry(dir.to_str().unwrap()), None);
        std::fs::write(dir.join("mafold.harness.mjs"), "").unwrap();
        std::fs::write(dir.join("mafold.harness.ts"), "").unwrap();
        assert_eq!(entry(dir.to_str().unwrap()), Some(dir.join("mafold.harness.ts")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_takes_a_file_url_on_every_platform() {
        assert_eq!(file_url(Path::new("/home/a/.mafold/hooks.mjs")), "file:///home/a/.mafold/hooks.mjs");
        assert_eq!(file_url(Path::new("C:\\Users\\a\\hooks.mjs")), "file:///C:/Users/a/hooks.mjs");
        assert_eq!(file_url(Path::new("\\\\?\\C:\\Users\\a\\hooks.mjs")), "file:///C:/Users/a/hooks.mjs");
    }

    #[test]
    fn a_changed_source_changes_the_stamp() {
        let dir = std::env::temp_dir().join(format!("ts-loop-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.ts");
        std::fs::write(&f, "1").unwrap();
        let before = stamp(std::slice::from_ref(&f));
        assert_eq!(stamp(std::slice::from_ref(&f)), before);
        std::fs::write(&f, "22").unwrap();
        assert_ne!(stamp(std::slice::from_ref(&f)), before);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `npm install` in the folder answers a plugin's peer `@mafold/harness`
    /// from beside it, and keeps what an earlier install wrote.
    #[test]
    fn the_plugins_folder_answers_the_sdk_itself() {
        let tmp = std::env::temp_dir().join(format!("mafold-plugins-folder-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&tmp).unwrap();
        let read = || serde_json::from_str::<Value>(&std::fs::read_to_string(tmp.join("package.json")).unwrap()).unwrap();
        plugins_folder(&tmp).unwrap();
        assert_eq!(read()["overrides"][SDK_NAME], json!("file:./mafold-harness"));
        assert!(tmp.join("mafold-harness/package.json").is_file());
        // One an older mafold made, with a plugin already in it.
        std::fs::write(tmp.join("package.json"), r#"{ "private": true, "dependencies": { "mafold-plugin-x": "^1.0.0" } }"#).unwrap();
        plugins_folder(&tmp).unwrap();
        assert_eq!(read()["dependencies"]["mafold-plugin-x"], json!("^1.0.0"));
        assert_eq!(read()["overrides"][SDK_NAME], json!("file:./mafold-harness"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn only_npm_names_are_fetched() {
        for ok in ["mafold-plugin-x", "@acme/memory", "x@^1.2", "@acme/memory@>=0.1 <1", "y@latest"] {
            assert!(npm_spec_ok(ok), "{ok}");
        }
        for bad in ["", "../x", "/abs/path", "git+https://github.com/a/b", "github:a/b", "X-Upper", "file:../x", "a b", "x@", "@acme", "x@$(rm -rf)"] {
            assert!(!npm_spec_ok(bad), "{bad}");
        }
    }

    #[test]
    fn the_plugin_list_keeps_each_switch_and_the_rest_of_the_file() {
        let file = "# ada · settings\n# keep me\n\n[run]\nmodel = \"opus\"\n\n[access]\nallow = [\"linsky\"]\n";
        let rows = json!([
            { "id": "memory", "from": "mafold-plugin-memory@1.0.0", "about": "Remembers" },
            { "id": "shout", "from": "harness file" },
        ]);
        let (next, on) = plugins_merge(file, &rows).unwrap();
        let next = next.expect("the list is new");
        assert!(next.starts_with("# ada · settings\n# keep me\n\n[run]\nplugins = { "), "{next}");
        assert!(next.contains("model = \"opus\"") && next.contains("allow = [\"linsky\"]"), "{next}");
        assert_eq!(on, json!({ "memory": true, "shout": true }).as_object().unwrap().clone());

        // Switched off on the web (the server wrote it back), then a new version.
        let off = next.replace("memory = { about = \"Remembers\", from = \"mafold-plugin-memory@1.0.0\", on = true }", "memory = { on = false, from = \"mafold-plugin-memory@1.0.0\", about = \"Remembers\" }");
        assert_ne!(off, next, "{next}");
        let (again, on) = plugins_merge(&off, &rows).unwrap();
        assert!(again.is_none(), "the same list writes nothing");
        assert_eq!(on["memory"], json!(false));
        let rows2 = json!([{ "id": "memory", "from": "mafold-plugin-memory@1.1.0", "about": "Remembers" }, { "id": "shout", "failed": true }]);
        let (bumped, on) = plugins_merge(&off, &rows2).unwrap();
        let bumped = bumped.unwrap();
        assert!(bumped.contains("mafold-plugin-memory@1.1.0") && bumped.contains("on = false"), "{bumped}");
        assert!(bumped.contains("shout = {"), "a plugin that didn't load this turn keeps its line: {bumped}");
        assert_eq!(on.get("shout"), None);

        // No [run] yet: one is added at the end.
        let (added, _) = plugins_merge("[chat.\"DM\"]\nid = \"4b62044f-3993-4376-8402-4d8b26df5924\"\n", &rows).unwrap();
        let added = added.unwrap();
        assert!(added.contains("\n\n[run]\nplugins = {"), "{added}");
        added.parse::<toml::Value>().unwrap();

        // Nothing loaded any more: the line goes.
        let (gone, _) = plugins_merge(&next, &json!([])).unwrap();
        assert!(!gone.unwrap().contains("plugins ="));
    }

    #[test]
    fn a_plugin_added_in_the_settings_stays_listed_and_moves_to_its_id_once_loaded() {
        let file = "[run]\nplugins = { mafold-plugin-memory = { on = false, npm = \"mafold-plugin-memory@^1\" } }\n";
        // Off, so the loop didn't load it: kept as it was.
        let (same, on) = plugins_merge(file, &json!([])).unwrap();
        assert!(same.is_none() && on.is_empty());
        // Loaded (on again by hand): listed by its id, switched as it was added.
        let file = file.replace("on = false", "on = true");
        let rows = json!([{ "id": "memory", "from": "mafold-plugin-memory@1.2.0", "npm": "mafold-plugin-memory@^1" }]);
        let (next, on) = plugins_merge(&file, &rows).unwrap();
        let next = next.unwrap();
        let t = plugins_table(&next).unwrap();
        assert_eq!(t.keys().collect::<Vec<_>>(), vec!["memory"]);
        assert_eq!(t["memory"]["npm"].as_str(), Some("mafold-plugin-memory@^1"));
        assert_eq!(on["memory"], json!(true));
        // Failed to load this turn: still listed.
        let (kept, _) = plugins_merge(&next, &json!([{ "id": "mafold-plugin-memory@^1", "failed": true }])).unwrap();
        assert!(kept.is_none());
    }

    #[test]
    fn the_store_keeps_values_by_key_and_forgets_on_null() {
        let agent = format!("store-test-{}", uuid::Uuid::new_v4().simple());
        assert_eq!(store_get(&agent, "n").unwrap(), Value::Null);
        store_set(&agent, "n", json!(1)).unwrap();
        store_set(&agent, "notes/a", json!({ "x": [1, 2] })).unwrap();
        assert_eq!(store_get(&agent, "n").unwrap(), json!(1));
        assert_eq!(store_keys(&agent, "notes/").unwrap(), ["notes/a"]);
        store_set(&agent, "n", Value::Null).unwrap();
        assert_eq!(store_get(&agent, "n").unwrap(), Value::Null);
        assert!(store_set(&agent, "", json!(1)).is_err());
        let _ = std::fs::remove_file(store_path(&agent));
    }
}
