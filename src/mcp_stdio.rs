//! MCP servers that run on this computer: the ones Codex, Claude or Cursor
//! already has here ([`found`]), and one of them running ([`ask`]) — what
//! stands behind an `mcp-local` connection (mafold-core `mcp_local`).
//!
//! - **Found, never typed.** A connection is made from a server's name in one
//!   of those settings, read here. No command to run ever arrives from
//!   somewhere else.
//! - **Kept running.** Starting `uvx rhinomcp` takes seconds, so a server stays
//!   up between calls and is stopped when nobody has asked it anything for
//!   [`IDLE`]. One that died is started again by the next call.
//! - **One JSON message a line**, both ways (MCP's stdio transport). Answers are
//!   matched by id, so calls can overlap; what a server prints on stderr is
//!   kept for the sentence that says why it failed.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use mafold_core::mcp_local::{Ask, LocalServer};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot};

/// How long a server may take to say hello: `uvx` and `npx` download it first.
const START: Duration = Duration::from_secs(90);
/// How long one call may take. A render in a 3D app is minutes, not seconds.
const CALL: Duration = Duration::from_secs(600);
/// How long a server nobody asks stays up.
const IDLE: Duration = Duration::from_secs(15 * 60);
/// How much of its stderr is kept.
const STDERR_LINES: usize = 12;

// ── the servers this computer has ─────────────────────────────────────────

/// A server in one app's settings here.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub server: LocalServer,
    /// Whose settings: `Codex`, `Claude Code`, `Claude`, `Cursor`.
    pub from: &'static str,
}

impl Found {
    /// What a screen elsewhere is told: the name, whose settings, and the
    /// program — never its arguments or environment, which may hold a key.
    pub fn told(&self) -> Value {
        let program = Path::new(&self.server.command).file_stem().map(|p| p.to_string_lossy().into_owned());
        json!({ "name": self.server.name, "from": self.from, "program": program.unwrap_or_default() })
    }
}

/// Every server the apps here start as a program, the same one once.
pub fn found() -> Vec<Found> {
    let Some(home) = crate::platform::home_dir() else { return Vec::new() };
    let codex = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home.join(".codex"));
    let desktop = if cfg!(target_os = "macos") {
        home.join("Library/Application Support/Claude")
    } else if cfg!(windows) {
        std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| home.join("AppData/Roaming")).join("Claude")
    } else {
        home.join(".config/Claude")
    };
    let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
    one_each(
        [
            in_codex(&read(codex.join("config.toml"))),
            in_json(&read(home.join(".claude.json")), "Claude Code"),
            in_json(&read(desktop.join("claude_desktop_config.json")), "Claude"),
            in_json(&read(home.join(".cursor/mcp.json")), "Cursor"),
        ]
        .concat(),
    )
}

fn one_each(all: Vec<Found>) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    for f in all {
        if !out.iter().any(|o| o.server == f.server) {
            out.push(f);
        }
    }
    out
}

/// `[mcp_servers.<name>]` in Codex's config.
fn in_codex(text: &str) -> Vec<Found> {
    let Ok(config) = text.parse::<toml::Value>() else { return Vec::new() };
    let Ok(servers) = serde_json::to_value(config.get("mcp_servers")) else { return Vec::new() };
    servers_in(&servers, "Codex")
}

/// `mcpServers` in Claude's and Cursor's.
fn in_json(text: &str, from: &'static str) -> Vec<Found> {
    let Ok(config) = serde_json::from_str::<Value>(text) else { return Vec::new() };
    servers_in(&config["mcpServers"], from)
}

/// The entries that start a program. One at an address (`url`) is linked by it
/// ("MCP server"), and one switched off stays off.
fn servers_in(servers: &Value, from: &'static str) -> Vec<Found> {
    let text = |v: &Value| v.as_str().map(str::to_string);
    let mut out: Vec<Found> = servers
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(_, s)| s["enabled"].as_bool() != Some(false) && s["disabled"].as_bool() != Some(true))
        .filter_map(|(name, s)| {
            Some(Found {
                server: LocalServer {
                    name: name.clone(),
                    command: text(&s["command"]).filter(|c| !c.trim().is_empty())?,
                    args: s["args"].as_array().into_iter().flatten().filter_map(text).collect(),
                    env: s["env"].as_object().into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), text(v)?))).collect(),
                    cwd: text(&s["cwd"]),
                },
                from,
            })
        })
        .collect();
    out.sort_by(|a, b| a.server.name.cmp(&b.server.name));
    out
}

// ── one of them, running ──────────────────────────────────────────────────

type Answers = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct Running {
    name: String,
    /// Lines to its stdin. A channel, so a call given up mid-way can still say
    /// so from a `Drop`.
    say: mpsc::UnboundedSender<Value>,
    answers: Answers,
    next: AtomicU64,
    gone: Arc<AtomicBool>,
    stderr: Arc<Mutex<VecDeque<String>>>,
    used: Mutex<Instant>,
    /// Ends the process, and what it started, when the last user lets go.
    _child: Child,
}

struct Child {
    #[cfg_attr(windows, allow(dead_code))]
    pid: Option<u32>,
    #[cfg(windows)]
    tree: Option<crate::platform::JobTree>,
    _process: tokio::process::Child,
}

impl Drop for Child {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.pid {
            unsafe {
                libc::killpg(pid as i32, libc::SIGTERM);
            }
        }
        #[cfg(windows)]
        if let Some(tree) = &self.tree {
            tree.kill();
        }
    }
}

/// A call still waited for. Dropped before its answer — the turn was stopped,
/// or it took too long — it tells the server to stop working on it.
struct Waiting<'a> {
    on: &'a Running,
    id: u64,
    over: bool,
}

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.on.answers.lock().unwrap().remove(&self.id);
        if !self.over {
            let _ = self.on.say.send(json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": self.id } }));
        }
    }
}

/// The folders `uvx`, `npx` and the like are installed to, which a daemon
/// started at login often doesn't have on its PATH.
fn more_bins() -> Vec<PathBuf> {
    let home = crate::platform::home_dir().unwrap_or_default();
    let mut dirs = vec![home.join(".local/bin"), home.join(".cargo/bin")];
    if cfg!(unix) {
        dirs.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    }
    dirs
}

/// The command as this computer can start it, else the name as written.
fn program(command: &str) -> std::ffi::OsString {
    crate::harness::resolve(command)
        .or_else(|| more_bins().into_iter().find_map(|d| crate::harness::resolve(&d.join(command).to_string_lossy())))
        .map_or_else(|| command.into(), Into::into)
}

impl Running {
    async fn start(server: &LocalServer) -> Result<Self, String> {
        let mut cmd = crate::platform::command(program(&server.command));
        cmd.args(&server.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        // This computer's environment without what is Mafold's or a model
        // key's, then what the server's own settings add.
        for (k, _) in std::env::vars_os() {
            let name = k.to_string_lossy();
            if name.starts_with("MAFOLD_") || crate::harness::is_fuel(&name) {
                cmd.env_remove(&k);
            }
        }
        let path = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).chain(more_bins()).collect::<Vec<_>>();
        if let Ok(path) = std::env::join_paths(path) {
            cmd.env("PATH", path);
        }
        cmd.envs(&server.env);
        match &server.cwd {
            Some(dir) => cmd.current_dir(dir),
            None => cmd.current_dir(crate::platform::home_dir().unwrap_or_else(|| PathBuf::from("."))),
        };
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{} couldn't start: `{}` isn't installed on this computer", server.name, server.command)
            } else {
                format!("{} couldn't start: {e}", server.name)
            }
        })?;
        let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        #[cfg(windows)]
        let tree = child.raw_handle().and_then(crate::platform::JobTree::of);
        let child = Child {
            pid: child.id(),
            #[cfg(windows)]
            tree,
            _process: child,
        };

        let (say, mut to_say) = mpsc::unbounded_channel::<Value>();
        let answers: Answers = Default::default();
        let gone = Arc::new(AtomicBool::new(false));
        let kept: Arc<Mutex<VecDeque<String>>> = Default::default();
        let mut stdin = stdin.ok_or("no stdin")?;
        tokio::spawn(async move {
            while let Some(line) = to_say.recv().await {
                if stdin.write_all(format!("{line}\n").as_bytes()).await.is_err() || stdin.flush().await.is_err() {
                    break;
                }
            }
        });
        let errors = kept.clone();
        let mut lines = BufReader::new(stderr.ok_or("no stderr")?).lines();
        let reading_errors = tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                let mut kept = errors.lock().unwrap();
                if kept.len() == STDERR_LINES {
                    kept.pop_front();
                }
                kept.push_back(line.chars().take(300).collect());
            }
        });
        let (waiting, ended, reply) = (answers.clone(), gone.clone(), say.downgrade());
        let mut lines = BufReader::new(stdout.ok_or("no stdout")?).lines();
        tokio::spawn(async move {
            while let Ok(Some(line)) = lines.next_line().await {
                // A server that prints something else on stdout is read past.
                let Ok(mut msg) = serde_json::from_str::<Value>(&line) else { continue };
                if let Some(method) = msg["method"].as_str() {
                    // It asks us something: we answer pings and offer nothing.
                    if !msg["id"].is_null() {
                        let mut back = json!({ "jsonrpc": "2.0", "id": msg["id"] });
                        match method {
                            "ping" => back["result"] = json!({}),
                            _ => back["error"] = json!({ "code": -32601, "message": "not offered" }),
                        }
                        if let Some(say) = reply.upgrade() {
                            let _ = say.send(back);
                        }
                    }
                    continue;
                }
                let Some(tx) = msg["id"].as_u64().and_then(|id| waiting.lock().unwrap().remove(&id)) else { continue };
                let _ = tx.send(match msg.get("error").filter(|e| !e.is_null()) {
                    Some(e) => Err(e["message"].as_str().map_or_else(|| e.to_string(), str::to_string)),
                    None => Ok(msg["result"].take()),
                });
            }
            // It closed its end. Its last words are on stderr: a moment for them.
            let _ = tokio::time::timeout(Duration::from_millis(300), reading_errors).await;
            ended.store(true, Ordering::SeqCst);
            waiting.lock().unwrap().clear();
        });

        let me = Self {
            name: server.name.clone(),
            say,
            answers,
            next: AtomicU64::new(1),
            gone,
            stderr: kept,
            used: Mutex::new(Instant::now()),
            _child: child,
        };
        me.request(
            "initialize",
            json!({
                "protocolVersion": mafold_core::mcp::PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "mafold", "version": env!("CARGO_PKG_VERSION") },
            }),
            START,
        )
        .await?;
        let _ = me.say.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
        Ok(me)
    }

    fn is_up(&self) -> bool {
        !self.gone.load(Ordering::SeqCst)
    }

    async fn request(&self, method: &str, params: Value, wait: Duration) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.answers.lock().unwrap().insert(id, tx);
        let mut waiting = Waiting { on: self, id, over: false };
        // Ended before the line above: nobody is left to answer it.
        if !self.is_up() {
            waiting.over = true;
            return Err(self.ended());
        }
        let _ = self.say.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        match tokio::time::timeout(wait, rx).await {
            Ok(Ok(answer)) => {
                waiting.over = true;
                answer.map_err(|why| format!("{}: {why}", self.name))
            }
            Ok(Err(_)) => {
                waiting.over = true;
                Err(self.ended())
            }
            Err(_) => Err(format!("{} didn't answer in {} seconds", self.name, wait.as_secs())),
        }
    }

    fn ended(&self) -> String {
        let said = self.stderr.lock().unwrap().iter().cloned().collect::<Vec<_>>().join("\n");
        if said.trim().is_empty() {
            format!("{} stopped", self.name)
        } else {
            format!("{} stopped: {}", self.name, said.trim())
        }
    }

    /// Every page of its tools.
    async fn tools(&self) -> Result<Value, String> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..50 {
            let params = cursor.take().map_or_else(|| json!({}), |c| json!({ "cursor": c }));
            let mut page = self.request("tools/list", params, START).await?;
            if let Some(more) = page["tools"].as_array_mut() {
                tools.append(more);
            }
            match page["nextCursor"].as_str().filter(|c| !c.is_empty()) {
                Some(c) => cursor = Some(c.to_string()),
                None => break,
            }
        }
        Ok(json!({ "tools": tools }))
    }
}

/// One slot per server, so two calls at once start it once.
type Slot = Arc<tokio::sync::Mutex<Option<Arc<Running>>>>;
static UP: LazyLock<Mutex<HashMap<LocalServer, Slot>>> = LazyLock::new(Default::default);

async fn running(server: &LocalServer) -> Result<Arc<Running>, String> {
    let slot = UP.lock().unwrap().entry(server.clone()).or_default().clone();
    let mut held = slot.lock().await;
    if let Some(up) = held.as_ref().filter(|r| r.is_up()) {
        *up.used.lock().unwrap() = Instant::now();
        return Ok(up.clone());
    }
    let up = Arc::new(Running::start(server).await?);
    *held = Some(up.clone());
    drop(held);
    tokio::spawn(stop_when_idle(slot, Arc::downgrade(&up)));
    Ok(up)
}

/// Let a server go once nothing has asked it for [`IDLE`] and no call is out.
async fn stop_when_idle(slot: Slot, up: std::sync::Weak<Running>) {
    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;
        let Some(now) = up.upgrade() else { return };
        let busy = !now.answers.lock().unwrap().is_empty();
        if now.is_up() && (busy || now.used.lock().unwrap().elapsed() < IDLE) {
            continue;
        }
        let mut held = slot.lock().await;
        if held.as_ref().is_some_and(|h| Arc::ptr_eq(h, &now)) {
            *held = None;
        }
        return;
    }
}

/// Ask a server on this computer, starting it if it isn't up.
pub async fn ask(server: LocalServer, ask: Ask) -> Result<Value, String> {
    let up = running(&server).await?;
    let answer = match ask {
        Ask::Tools => up.tools().await,
        Ask::Call { tool, arguments } => up.request("tools/call", json!({ "name": tool, "arguments": arguments }), CALL).await,
    };
    *up.used.lock().unwrap() = Instant::now();
    answer
}

/// [`ask`], given up on after `wait` — but a server still starting then goes on
/// starting, so the next ask finds it up. `Ok(None)`: not in time.
pub async fn ask_within(server: LocalServer, what: Ask, wait: Duration) -> Result<Option<Value>, String> {
    let by = tokio::time::Instant::now() + wait;
    let starting = {
        let server = server.clone();
        tokio::spawn(async move { running(&server).await.map(|_| ()) })
    };
    match tokio::time::timeout_at(by, starting).await {
        Err(_) => return Ok(None),
        Ok(started) => started.map_err(|e| e.to_string())??,
    }
    tokio::time::timeout_at(by, ask(server, what)).await.map_or(Ok(None), |a| a.map(Some))
}

/// How long the daemon's listener stays with one call from another computer:
/// it answers one at a time, and who asked has stopped waiting by then
/// (mafold-api `CALL_TIMEOUT`, 30 s).
pub const RELAYED: Duration = Duration::from_secs(28);

/// [`ask`], as mafold-core takes it; `within` a time, for [`RELAYED`] calls.
pub fn executor(within: Option<Duration>) -> mafold_core::connections::LocalMcp {
    Arc::new(move |server, what| {
        Box::pin(async move {
            let Some(wait) = within else { return ask(server, what).await };
            let name = server.name.clone();
            ask_within(server, what, wait).await?.ok_or_else(|| {
                format!("{name} is still starting or working after {} seconds — ask again in a moment, or ask on that computer", wait.as_secs())
            })
        })
    })
}

/// End every server this process started — a command that is about to exit.
pub fn stop_all() {
    for (_, slot) in UP.lock().unwrap().drain() {
        if let Ok(mut held) = slot.try_lock() {
            *held = None;
        }
    }
}

/// The pictures in a tool's answer, each kept in a file of its own, in the
/// order they came: a picture is no use as base64 in a terminal, and as a file
/// it can be looked at or attached.
pub fn keep_pictures(answer: &mut Value) -> Vec<PathBuf> {
    use base64::Engine as _;
    let mut kept = Vec::new();
    for item in answer["content"].as_array_mut().into_iter().flatten().filter(|i| i["type"] == "image") {
        let Some(bytes) = item["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d.trim()).ok()) else { continue };
        let ext = match item["mimeType"].as_str() {
            Some("image/jpeg") => "jpg",
            Some("image/webp") => "webp",
            Some("image/gif") => "gif",
            _ => "png",
        };
        let dir = std::env::temp_dir().join("mafold-mcp");
        let path = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4().simple()));
        if std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, bytes)).is_err() {
            continue;
        }
        *item = json!({ "type": "text", "text": format!("[picture saved at {}]", path.display()) });
        kept.push(path);
    }
    kept
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A stand-in server: a tool that adds, one that draws, one that is slow,
    /// one that ends the process, over two pages.
    pub(crate) fn stand_in(tag: &str) -> LocalServer {
        let dir = std::env::temp_dir().join(format!("mf-mcp-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("server.py");
        std::fs::write(&file, include_str!("../tests/fixtures/mcp_server.py")).unwrap();
        LocalServer {
            name: "stand-in".into(),
            command: "python3".into(),
            args: vec![file.to_string_lossy().into_owned()],
            env: BTreeMap::from([("GREETING".to_string(), "hello".to_string())]),
            cwd: None,
        }
    }

    fn call(tool: &str, arguments: Value) -> Ask {
        Ask::Call { tool: tool.into(), arguments }
    }

    #[test]
    fn the_servers_codex_and_claude_have_here_are_found() {
        let codex = in_codex(
            "model = \"gpt-6.3-astra\"\n[mcp_servers.rhino]\ncommand = \"uvx\"\nargs = [\"rhinomcp\"]\nenv = { TOKEN = \"s3cret\" }\n\
             [mcp_servers.off]\ncommand = \"x\"\nenabled = false\n[mcp_servers.figma]\nurl = \"https://mcp.figma.com/mcp\"\n",
        );
        assert_eq!(codex.len(), 1, "one switched off and one at an address aren't offered: {codex:?}");
        assert_eq!((codex[0].server.name.as_str(), codex[0].server.args.as_slice()), ("rhino", &["rhinomcp".to_string()][..]));
        assert_eq!(codex[0].told(), json!({ "name": "rhino", "from": "Codex", "program": "uvx" }));
        let claude = in_json(
            r#"{"mcpServers":{"rhino":{"type":"stdio","command":"uvx","args":["rhinomcp"],"env":{"TOKEN":"s3cret"}},"blender":{"command":"/opt/b/uvx","args":["blender-mcp"]}}}"#,
            "Claude Code",
        );
        assert_eq!(claude.iter().map(|f| f.server.name.as_str()).collect::<Vec<_>>(), ["blender", "rhino"]);
        let all = one_each([codex, claude].concat());
        assert_eq!(all.iter().map(|f| (f.server.name.as_str(), f.from)).collect::<Vec<_>>(), [("rhino", "Codex"), ("blender", "Claude Code")]);
        assert!(in_codex("not = [toml").is_empty() && in_json("", "Claude").is_empty());
    }

    #[tokio::test]
    async fn a_server_is_started_once_and_asked() {
        let s = stand_in("ask");
        let tools = mafold_core::mcp_local::method_specs(&ask(s.clone(), Ask::Tools).await.unwrap());
        assert_eq!(tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["add", "draw", "slow", "die"], "both pages");
        // Two at once, the slow one first: each gets its own answer.
        let (slow, sum) = tokio::join!(ask(s.clone(), call("slow", json!({}))), ask(s.clone(), call("add", json!({ "a": 2, "b": 3 }))));
        assert_eq!(slow.unwrap()["content"][0]["text"], "done");
        let sum = sum.unwrap()["content"][0]["text"].as_str().unwrap().to_string();
        let pid = sum.split(' ').nth(2).unwrap().to_string();
        assert!(sum.starts_with("5 hello "), "its own settings' environment: {sum}");
        // A tool that isn't there is the server's own words.
        assert!(ask(s.clone(), call("nope", json!({}))).await.unwrap_err().contains("no tool nope"));
        // It dies: that call says why, and the next one gets a new one.
        let why = ask(s.clone(), call("die", json!({}))).await.unwrap_err();
        assert!(why.contains("stopped") && why.contains("Rhino closed"), "{why}");
        let again = ask(s, call("add", json!({ "a": 1, "b": 1 }))).await.unwrap()["content"][0]["text"].as_str().unwrap().to_string();
        assert!(again.starts_with("2 ") && !again.ends_with(&pid), "{again} after {pid}");
    }

    #[tokio::test]
    async fn a_server_that_isnt_installed_says_so() {
        let s = LocalServer { command: "no-such-program-here".into(), ..stand_in("missing") };
        let why = ask(s, Ask::Tools).await.unwrap_err();
        assert!(why.contains("isn't installed on this computer"), "{why}");
    }
}
