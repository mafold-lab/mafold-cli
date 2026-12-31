//! The `computer` driver's protocol — what a machine of your own offers, and
//! how a request for it is read.
//!
//! Every other connection ends in an HTTP request, so the core can both decide
//! *what* to do and *do* it. This one ends in a process, and a process is not
//! something four of the five surfaces that link this core may run: a browser
//! tab cannot, and an iOS app must not. So the module splits along that line —
//! the **protocol** (method names, argument shapes, result shapes, limits) lives
//! here, shared, and the **execution** is installed by whichever host can
//! honestly perform it ([`Runtime::attach_computer`](crate::connections::Runtime::attach_computer),
//! today only mafold-cli's daemon).
//!
//! That is not a compromise, it is the point: a host with no executor attached
//! silently declines a computer call before claiming it, so the machine that
//! *can* answer gets the claim instead of losing a race to a phone.

use serde_json::{json, Value};

/// The name the registry row uses in `native_api`. Data names the driver; this
/// is the code it names.
pub const DRIVER: &str = "computer";

/// The longest a `shell.exec` may run before it is killed and its partial
/// output returned.
///
/// Tied to the api's 30s park on `callConnection`, deliberately and with room
/// to spare: a caller that is going to be told "no device answered in 30s"
/// learns nothing, whereas a caller that gets 25 seconds of output plus
/// `timed_out: true` learns exactly where the command got stuck. Anything
/// longer is a different verb — `shell.spawn`, which returns immediately and is
/// read back with `shell.status`.
pub const MAX_EXEC_MS: u64 = 25_000;

/// What a caller gets if it names no timeout. Short enough that a hung command
/// is a fast, legible failure rather than a stalled turn.
pub const DEFAULT_EXEC_MS: u64 = 15_000;

/// Per-stream output cap. Both streams ride home as JSON through a relay that
/// parks a caller's request, so an unbounded `cat` of a log file is a way to
/// hurt the server rather than a way to read a log. Whatever is dropped is
/// reported (`truncated`), never silently swallowed.
pub const MAX_OUTPUT: usize = 64 * 1024;

/// One request, already validated. The host's executor sees only this — it
/// never parses JSON, so a second host cannot disagree about what
/// `timeout_ms: 0` means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// Run to completion (or to `timeout_ms`) and answer with the output.
    Exec {
        cmd: String,
        cwd: Option<String>,
        timeout_ms: u64,
    },
    /// Start it and let go. Survives this call, the daemon's restart, and the
    /// caller hanging up — the point of the verb.
    Spawn { cmd: String, cwd: Option<String> },
    /// How is it going, and what has it printed?
    Status { task_id: String, tail: usize },
    /// Stop it. The task's own process GROUP, not just the pid it started with:
    /// a shell that forked children and exited would otherwise leave them
    /// running under a task that reports itself dead.
    Kill { task_id: String },
    /// A JavaScript program for the browser of the Mafold desktop app on this
    /// machine (`mafold browser run`'s, over the same door): `agent` is who
    /// asked — the api's `from`, never the caller's own word — and is the name
    /// the app asks the person about.
    BrowserRun {
        program: String,
        profile: String,
        /// Files on this machine the program may upload, as the call names them.
        files: Vec<String>,
        /// Connections of the owner's whose secret the program is given.
        secrets: Vec<String>,
        timeout_ms: u64,
        agent: String,
    },
    /// A browser run still going when `browser.run` had to answer: its end.
    BrowserStatus { run_id: String },
    /// A JavaScript program for the apps on this machine, through its Mafold
    /// desktop app (`mafold computer run`'s): `agent` as in `BrowserRun`.
    ComputerRun { program: String, timeout_ms: u64, agent: String },
    /// A computer run still going when `computer.run` had to answer: its end.
    ComputerStatus { run_id: String },
}

/// The methods the app asks the person about, by who called: the host hands
/// those the asker ([`CALLER_KEY`]).
pub fn asks_as_caller(method: &str) -> bool {
    matches!(method, "browser.run" | "computer.run")
}

/// The key under which a host hands the asker (the api's `from`) to
/// [`parse`]. Whatever a caller put there itself is overwritten first
/// (`connections::handle_event`), so a call can't name another agent.
pub const CALLER_KEY: &str = "_caller";

/// How long a browser program may take unless the call says (seconds; the
/// desktop app's `RUN_MS`), and at most.
pub const BROWSER_RUN_S: u64 = 600;
pub const MAX_BROWSER_RUN_S: u64 = 3600;

/// Lines of output `shell.status` returns when the caller names no `tail`.
pub const DEFAULT_TAIL: usize = 200;

/// Read a relayed `{method, params}` into a [`Job`].
///
/// Rejects rather than defaults wherever a default would be a guess about what
/// the caller wanted to RUN. `cmd` is the whole of it: this driver hands a
/// string to a shell, which is what makes it useful and is also why nothing
/// here tries to look inside it. There is no allowlist, no argv splitting, and
/// no quoting to get wrong — the machine's own user account is the boundary,
/// and the owner chose that boundary knowingly.
pub fn parse(method: &str, params: &Value) -> Result<Job, String> {
    let str_of = |k: &str| {
        params
            .get(k)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let cmd = || {
        str_of("cmd")
            .or_else(|| str_of("command"))
            .ok_or_else(|| format!("{method} needs `cmd` — the command line to run"))
    };
    let task_id = || {
        str_of("task_id")
            .ok_or_else(|| format!("{method} needs `task_id`, as returned by shell.spawn"))
    };
    let program = || {
        params
            .get("program")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .ok_or_else(|| format!("{method} needs `program` — the JavaScript to run"))
    };
    let program_ms = || {
        params
            .get("timeout_s")
            .and_then(Value::as_u64)
            .unwrap_or(BROWSER_RUN_S)
            .clamp(1, MAX_BROWSER_RUN_S)
            * 1000
    };
    let names = |key: &str, what: &str| match params.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => v
            .as_array()
            .and_then(|a| a.iter().map(|f| f.as_str().filter(|s| !s.is_empty()).map(str::to_string)).collect::<Option<Vec<_>>>())
            .ok_or_else(|| format!("{method}: `{key}` is a list of {what}")),
    };
    let agent = || {
        str_of(CALLER_KEY)
            .ok_or_else(|| format!("{method}: this call doesn't say who asked, so the app can't ask the person about them"))
    };
    match method {
        "shell.exec" => {
            let asked = params
                .get("timeout_ms")
                .and_then(Value::as_u64)
                .unwrap_or(DEFAULT_EXEC_MS);
            Ok(Job::Exec {
                cmd: cmd()?,
                cwd: str_of("cwd"),
                // Clamped, not refused. A caller asking for ten minutes is
                // asking for something reasonable that this verb cannot do; it
                // gets 25 seconds and `timed_out: true`, which names the
                // situation, where an error would just look like a rejection.
                timeout_ms: asked.clamp(1, MAX_EXEC_MS),
            })
        }
        "shell.spawn" => Ok(Job::Spawn {
            cmd: cmd()?,
            cwd: str_of("cwd"),
        }),
        "shell.status" => Ok(Job::Status {
            task_id: task_id()?,
            tail: params
                .get("tail")
                .and_then(Value::as_u64)
                .map(|n| n.clamp(1, 5_000) as usize)
                .unwrap_or(DEFAULT_TAIL),
        }),
        "shell.kill" => Ok(Job::Kill { task_id: task_id()? }),
        "browser.run" => Ok(Job::BrowserRun {
            program: program()?,
            profile: str_of("profile").unwrap_or_else(|| "default".into()),
            files: names("files", "paths on this machine")?,
            secrets: names("secrets", "connection names")?,
            timeout_ms: program_ms(),
            agent: agent()?,
        }),
        "computer.run" => Ok(Job::ComputerRun { program: program()?, timeout_ms: program_ms(), agent: agent()? }),
        "computer.status" => Ok(Job::ComputerStatus {
            run_id: str_of("run_id")
                .ok_or_else(|| format!("{method} needs `run_id`, as returned by computer.run"))?,
        }),
        "browser.status" => Ok(Job::BrowserStatus {
            run_id: str_of("run_id")
                .ok_or_else(|| format!("{method} needs `run_id`, as returned by browser.run"))?,
        }),
        other => Err(format!(
            "`{other}` is not something a computer offers — it has {}",
            METHODS
                .iter()
                .map(|m| m.name)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Is this method one of ours?
///
/// The pre-claim gate uses it to stay cheap: on a device that can spawn
/// processes at all, the only calls whose answer depends on WHICH machine we
/// are are these four. Everything else — an MCP tool, codex's `responses`, the
/// reserved `tools/list` — is answered identically by any device holding the
/// key, so making them pay a `listConnections` round trip before every claim
/// would slow the common path to protect a case it cannot be.
pub fn owns_method(method: &str) -> bool {
    METHODS.iter().any(|m| m.name == method)
}

/// One method, as both the catalog and the error above need it.
pub struct Method {
    pub name: &'static str,
    pub description: &'static str,
    pub schema: fn() -> Value,
    /// MCP's `readOnlyHint`, and honest for once: we are the provider here, so
    /// unlike a third party's self-report this is a fact about code in this
    /// repo. `shell.status` really does only read.
    pub read_only: bool,
}

pub const METHODS: &[Method] = &[
    Method {
        name: "shell.exec",
        description: "Run a shell command on this machine and wait for it. Returns exit code, \
                      stdout and stderr. Killed at 25s — use shell.spawn for anything longer.",
        schema: exec_schema,
        read_only: false,
    },
    Method {
        name: "shell.spawn",
        description: "Start a shell command and return immediately with a task id. The command \
                      keeps running after the call ends; read it back with shell.status.",
        schema: spawn_schema,
        read_only: false,
    },
    Method {
        name: "shell.status",
        description: "Whether a spawned task is still running, its exit code once it isn't, and \
                      the tail of its combined output.",
        schema: status_schema,
        read_only: true,
    },
    Method {
        name: "shell.kill",
        description: "Terminate a spawned task and its child processes.",
        schema: kill_schema,
        read_only: false,
    },
    Method {
        name: "browser.run",
        description: "Use the web on this machine: run one JavaScript program in the browser of the \
                      Mafold desktop app here, in tabs it opens in the background of the owner's tab \
                      row, signed in where they are. Never install Playwright, Puppeteer or a browser \
                      for this. The program is the body of an async function with \
                      `browser.open(url, {stack: \"name\"})` → tab (`stack`: the tab stack it goes in, made \
                      if there is none), `browser.row()` → every tab open: [{id, url, title, by, …}] (`by`: the agent \
                      that opened it), `browser.resume(id)` → a tab that is open, yours or the owner's, as it is, `browser.close(ids)`, \
                      `browser.ask(why)` (hands the tabs to the person for a sign-in, a code or a captcha), \
                      `console.log`, `sleep(ms)`; a tab has goto(url), look() (→ {url, title, text, items: [{ref, role, name}]}), \
                      click(ref|words), fill(target, text), upload(target, file) (a file of `files`), type(text), key(\"Enter\"), \
                      scroll(px) (a number, negative: up), wait(ms) or wait(\"words\"), read() (→ {url, title, text}), shot(name), \
                      download(target) (presses it, → {name, path, size}, a path on this machine), login(user?) (puts in the login the \
                      browser keeps for the site), evaluate(fn, arg) (runs a function in the page), close(). Do the whole job in ONE tab: go from page \
                      to page in it, several steps in one program; it stays open when the program ends, so go on in it next time \
                      with `browser.resume(id)` instead of opening another, and close what the owner needn't see. To search a site, \
                      open its front page and use its own search box: a search address opened straight is what sites answer with \
                      a check. Met by a check (a captcha, a code to scan), search from the front page; still there, `browser.ask(why)` \
                      before giving the site up. A program that throws closes the tabs it opened. Passwords are yours to fill: a saved one with login(), one in a connection by naming it in `secrets` \
                      (the program has it as `secrets[\"<name>\"]`), a new account's made up in the program with crypto.getRandomValues; the \
                      browser keeps that one. Never write one in the program, log it or return it. Returns {ok, value | error, log, shots (paths on \
                      this machine)}; a run past ~20 s answers {run_id, running} instead — read its \
                      end with browser.status. The app asks the owner once before an agent's first run. \
                      By default work in the owner's profile; tabs you do need side by side go in one stack \
                      named for the job. Work that could change something in their profile (signing in or out, another \
                      account, a cart, a site's settings) goes in your own: `profile: \"own\"`.",
        schema: browser_run_schema,
        read_only: false,
    },
    Method {
        name: "browser.status",
        description: "How a browser.run that was still going ended: the same answer browser.run gives, \
                      or {running: true} while it goes on.",
        schema: browser_status_schema,
        read_only: true,
    },
    Method {
        name: "computer.run",
        description: "Use the apps on this machine (a Mac): run one JavaScript program that looks, clicks and types in \
                      the owner's own apps through the Mafold desktop app here, in the background while they go on in \
                      theirs. For the web use browser.run. The program is the body of an async function with \
                      `computer.open(name)` → app (by name or bundle id), `computer.apps()` → [{id, name, running, use}], \
                      `computer.ask(why)` (hands the app to the owner for a password or a code, and waits), `console.log`, \
                      `sleep(ms)`; an app has windows(), look({find}) (→ {title, w, h, text, items: [{ref, role, name, value}], note}), \
                      shot(name) (a picture), click(target, {count, button}) — target: a ref of the last look, the words on the \
                      thing, or {x, y} of the last picture — type(text, {at: target}), fill(target, text), key(\"cmd+s\"), \
                      scroll(notches, {at}); each takes {window: id}, and {front: true} where the app takes nothing in the \
                      background. They answer {done: \"confirmed\" | \"unsure\"}: after an unsure one, look again. An app that names \
                      little of what is in it (the look's `note`) is worked by its picture: shot, open it, then {x, y} in the next \
                      program. Never a password field; password managers, System Settings and Mafold are never lent, terminals only \
                      looked at. The app asks the owner once for each app, \
                      and shows them each press that sends, pays or deletes (Return and typed new lines too) before it is made: a \
                      no throws `declined`, so leave it there and tell them. When they use the \
                      app themselves the run waits until they hand it back. One program at a time. Returns {ok, value | error, log, shots (paths on \
                      this machine)}; a run past ~20 s answers {run_id, running} instead — read its end with computer.status.",
        schema: computer_run_schema,
        read_only: false,
    },
    Method {
        name: "computer.status",
        description: "How a computer.run that was still going ended: the same answer computer.run gives, \
                      or {running: true} while it goes on.",
        schema: browser_status_schema,
        read_only: true,
    },
];

fn computer_run_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "program": { "type": "string", "description": "The JavaScript: the body of an async function; what it returns comes back as `value`." },
            "timeout_s": { "type": "integer", "description": "Seconds the program may take: 1–3600. Default 600." },
        },
        "required": ["program"],
    })
}

fn browser_run_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "program": { "type": "string", "description": "The JavaScript: the body of an async function; what it returns comes back as `value`." },
            "profile": { "type": "string", "description": "`default`: the owner's. `own`: one of your own, kept between runs, signed in nowhere until someone signs in there. Or a profile id (`p-` and 8 hex digits)." },
            "files": { "type": "array", "items": { "type": "string" }, "description": "Paths on this machine of the files the program may upload, 20 at most: `tab.upload(target, \"name.zip\")` presses the thing that asks for a file and answers with it." },
            "secrets": { "type": "array", "items": { "type": "string" }, "description": "Connections whose secret the program needs, a password to fill: it has each as `secrets[\"<name>\"]`, and never hand it over yourself. Masked in what comes back." },
            "timeout_s": { "type": "integer", "description": "Seconds the program may take: 1–3600. Default 600." },
        },
        "required": ["program"],
    })
}

fn browser_status_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "run_id": { "type": "string" } },
        "required": ["run_id"],
    })
}

fn exec_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "cmd": { "type": "string", "description": "Command line, run through the machine's shell." },
            "cwd": { "type": "string", "description": "Working directory. Defaults to the daemon's home." },
            "timeout_ms": {
                "type": "integer",
                "description": "Give up after this long and return partial output with timed_out: true. Capped at 25000.",
            },
        },
        "required": ["cmd"],
    })
}

fn spawn_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "cmd": { "type": "string" },
            "cwd": { "type": "string" },
        },
        "required": ["cmd"],
    })
}

fn status_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "task_id": { "type": "string" },
            "tail": { "type": "integer", "description": "Last N lines of output. Default 200." },
        },
        "required": ["task_id"],
    })
}

fn kill_schema() -> Value {
    json!({
        "type": "object",
        "properties": { "task_id": { "type": "string" } },
        "required": ["task_id"],
    })
}

/// The catalog in the CORE's own vocabulary, for the paths that ask a
/// connection what it can do without going through `tools/list`
/// (`mafold connection methods`, the daemon's MCP aggregator).
///
/// Same four rows, one source. A second hand-written list here is how the cli
/// would end up printing a verb the driver no longer implements.
pub fn method_specs() -> Vec<crate::mcp::MethodSpec> {
    METHODS
        .iter()
        .map(|m| crate::mcp::MethodSpec {
            name: m.name.to_string(),
            title: m.name.to_string(),
            description: m.description.to_string(),
            input_schema: (m.schema)(),
            read_only: m.read_only,
        })
        .collect()
}

/// The catalog, in the shape `tools/list` already speaks.
///
/// A computer answers this for real, unlike the other native driver: `codex`'s
/// `responses` is a model call that no agent should see as a tool, while these
/// four ARE the tools. Same reserved method, same envelope — an agent that can
/// use a Notion connection can use a laptop without learning anything new.
pub fn catalog() -> Value {
    json!({
        "tools": METHODS
            .iter()
            .map(|m| json!({
                "name": m.name,
                "title": m.name,
                "description": m.description,
                "inputSchema": (m.schema)(),
                "readOnly": m.read_only,
            }))
            .collect::<Vec<_>>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A browser run asks as the agent the api named (`_caller`, written by
    /// `handle_event`), never as nobody; its seconds are clamped like exec's.
    #[test]
    fn a_browser_run_names_who_asked_and_clamps_its_time() {
        let job = parse("browser.run", &json!({ "program": "return 1", "timeout_s": 99_999, CALLER_KEY: "ops:bot" })).unwrap();
        assert_eq!(
            job,
            Job::BrowserRun { program: "return 1".into(), profile: "default".into(), files: vec![], secrets: vec![], timeout_ms: MAX_BROWSER_RUN_S * 1000, agent: "ops:bot".into() }
        );
        let with = |files: Value| parse("browser.run", &json!({ "program": "x", "files": files, CALLER_KEY: "ops:bot" }));
        assert!(matches!(with(json!(["/tmp/a.zip"])).unwrap(), Job::BrowserRun { files, .. } if files == ["/tmp/a.zip"]));
        let given = parse("browser.run", &json!({ "program": "x", "secrets": ["db-password"], CALLER_KEY: "ops:bot" })).unwrap();
        assert!(matches!(given, Job::BrowserRun { secrets, .. } if secrets == ["db-password"]));
        assert!(parse("browser.run", &json!({ "program": "x", "secrets": "db", CALLER_KEY: "ops:bot" })).unwrap_err().contains("connection names"));
        assert!(with(json!("/tmp/a.zip")).unwrap_err().contains("files"));
        assert!(with(json!(["/tmp/a.zip", 7])).unwrap_err().contains("files"));
        assert!(parse("browser.run", &json!({ "program": "return 1" })).unwrap_err().contains("who asked"));
        assert!(parse("browser.run", &json!({ CALLER_KEY: "ops:bot" })).unwrap_err().contains("program"));
        assert!(owns_method("browser.run") && owns_method("browser.status"));
    }

    /// So does a computer run; and only those two are told who asked.
    #[test]
    fn a_computer_run_names_who_asked() {
        let job = parse("computer.run", &json!({ "program": "return 1", "timeout_s": 5, CALLER_KEY: "ops:bot" })).unwrap();
        assert_eq!(job, Job::ComputerRun { program: "return 1".into(), timeout_ms: 5_000, agent: "ops:bot".into() });
        assert!(parse("computer.run", &json!({ "program": "return 1" })).unwrap_err().contains("who asked"));
        assert!(parse("computer.run", &json!({ CALLER_KEY: "ops:bot" })).unwrap_err().contains("program"));
        assert_eq!(parse("computer.status", &json!({ "run_id": "r1" })).unwrap(), Job::ComputerStatus { run_id: "r1".into() });
        assert!(parse("computer.status", &json!({})).unwrap_err().contains("computer.run"));
        assert!(owns_method("computer.run") && owns_method("computer.status"));
        let told: Vec<_> = METHODS.iter().map(|m| m.name).filter(|m| asks_as_caller(m)).collect();
        assert_eq!(told, ["browser.run", "computer.run"]);
    }

    #[test]
    fn a_timeout_beyond_the_relay_budget_is_clamped_not_refused() {
        let job = parse("shell.exec", &json!({ "cmd": "sleep 600", "timeout_ms": 600_000 })).unwrap();
        assert_eq!(
            job,
            Job::Exec {
                cmd: "sleep 600".into(),
                cwd: None,
                timeout_ms: MAX_EXEC_MS
            }
        );
    }

    /// `timeout_ms: 0` used to mean "no timeout" in the first cut, which is the
    /// one value that must NOT mean that: a caller who sends it gets a process
    /// nothing will ever kill, on someone else's machine.
    #[test]
    fn zero_is_the_shortest_timeout_not_an_infinite_one() {
        let Job::Exec { timeout_ms, .. } =
            parse("shell.exec", &json!({ "cmd": "x", "timeout_ms": 0 })).unwrap()
        else {
            panic!("exec")
        };
        assert_eq!(timeout_ms, 1);
    }

    #[test]
    fn a_missing_command_is_a_sentence_not_an_empty_run() {
        let e = parse("shell.exec", &json!({ "cwd": "/tmp" })).unwrap_err();
        assert!(e.contains("cmd"), "{e}");
    }

    /// The error a caller sees for a typo must list what does exist — this is
    /// the only place an agent that skipped `tools/list` can learn the names.
    #[test]
    fn an_unknown_method_names_the_real_ones() {
        let e = parse("shell.run", &json!({})).unwrap_err();
        for m in ["shell.exec", "shell.spawn", "shell.status", "shell.kill"] {
            assert!(e.contains(m), "{e} must mention {m}");
        }
    }

    #[test]
    fn the_catalog_is_every_method_and_says_which_only_read() {
        let cat = catalog();
        let tools = cat["tools"].as_array().unwrap();
        assert_eq!(tools.len(), METHODS.len());
        let status = tools.iter().find(|t| t["name"] == "shell.status").unwrap();
        assert_eq!(status["readOnly"], json!(true));
        assert_eq!(tools[0]["inputSchema"]["required"], json!(["cmd"]));
    }
}
