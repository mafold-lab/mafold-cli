//! `mafold browser …` — a program for the browser of the Mafold desktop app on
//! this computer (its cap `browser-runs`, flag `browserRuns`; ops 12-12, after
//! ego lite). The agent hands the whole job over once, as JavaScript, and the
//! app runs it beside its browser, in tabs it opens in the background of the
//! person's tab row (mafold-desktop src/main/browserRuns/). What comes back:
//! what the program logged, the pictures it took, and what it returned: one
//! trip for the whole job, not one a step.
//!
//! The door is a socket only this account on this computer can open — a Unix
//! socket, or on Windows a named pipe — named in a key file the app writes to
//! the mafold home while it lends its browser: `~/.mafold/browser-door.json`.
//! No key, no app listening. The person allows an agent once per profile. Where
//! the key names them (`user`, flag `browserConsent`), that is a consent card in
//! the chat (mafold-api `browser_use`): the server gives an allowed agent a
//! ticket for the run, which the app checks there. Where it doesn't, the app
//! asks in its own dialog before the first run.
//!
//! The wire (door.ts), one JSON object a line, either way:
//!   → hello {token, agent}            ← hello {app}
//!   → run {id, program, profile, timeout_ms, ticket?}
//!   ← run {id, run} · state {state, why, settings} · log · shot {name, jpeg} · done {ok, value | error, message}
//! A connection that goes stops its runs, so Ctrl-C here stops the program.

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use base64::Engine as _;
use clap::Subcommand;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use crate::client::Client;
use crate::conceal::Concealer;

/// What the app lends an agent's program, each by a door of its own (its key in
/// the mafold home: mafold-desktop browserRuns/plan.ts `DOOR_FILES`) that
/// speaks the same frames: its browser, or the person's own apps
/// (computer_run.rs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lent {
    Browser,
    Computer,
}

impl Lent {
    pub(crate) fn file(self) -> &'static str {
        match self {
            Lent::Browser => "browser-door.json",
            Lent::Computer => "computer-door.json",
        }
    }

    /// What no key here means, said once.
    pub(crate) fn closed(self) -> &'static str {
        match self {
            Lent::Browser => NO_APP,
            Lent::Computer => crate::computer_run::NO_APP,
        }
    }

    /// The app lends it here now: its key is there. The prompt says so only
    /// then (agent.rs `browser_advice`, `computer_advice`).
    pub(crate) fn open(self) -> bool {
        self.key_path().is_file()
    }

    pub(crate) fn key_path(self) -> PathBuf {
        home().join(self.file())
    }

    fn name(self) -> &'static str {
        match self {
            Lent::Browser => "browser",
            Lent::Computer => "computer",
        }
    }
}
/// What the door speaks (plan.ts `DOOR_VERSION`).
const DOOR_VERSION: u64 = 1;
/// The agent's own profile (plan.ts `OWN_PROFILE`).
pub(crate) const OWN_PROFILE: &str = "own";
/// The client's own name for the run it asks for: echoed, never used.
const RUN_ID: &str = "cli";
/// How long a run may take unless `--timeout` says (plan.ts `RUN_MS`), and at most.
const RUN_S: u64 = 600;
const MAX_RUN_S: u64 = 3600;
/// The longest program the app takes (plan.ts `MAX_PROGRAM`).
pub(crate) const MAX_PROGRAM: usize = 256 * 1024;
/// How long an app that macOS restarts for a setting has to be back.
const BACK: Duration = Duration::from_secs(180);
const MAX_RESTARTS: usize = 3;
/// It didn't come back, or never stopped restarting.
const RESTARTS: &str = "Mafold quit for a macOS setting it needs and wasn't back in time. Nothing was done in any app: \
ask your owner to open Mafold, then run this again";
/// The most files a run takes (plan.ts `MAX_FILES`).
const MAX_FILES: usize = 20;

#[derive(Subcommand)]
pub enum BrowserCmd {
    /// Run a JavaScript program in the browser of the Mafold desktop app on
    /// this computer, in tabs it opens in the background of your owner's tab
    /// row, signed in where they are.
    ///
    /// Write the whole job as one program and hand it over once: what it logs
    /// is printed as it comes, each `shot` is saved as a .jpg (the path is
    /// printed: `mafold attach` it), and what it returns is printed last, as
    /// `result: <JSON>`. Your owner allows you once per profile, on a card in
    /// this chat (`--why` goes on it): the first run posts it and does nothing
    /// else, so end your turn; you are woken with the answer, then run it again.
    /// Ctrl-C stops the program.
    ///
    /// The program is the body of an async function, given:
    ///
    ///   browser.open(url, {stack: "name"})
    ///                            a new tab, in the background, once its page has loaded; `stack` puts it in
    ///                            the tab stack of that name in your owner's tab list, made for you if there
    ///                            is none (it shows from its second tab)
    ///   browser.resume(id)       a tab that is open, as it is: one an earlier run left, or your owner's own. Its id
    ///                            is from browser.row(), or the line a run that leaves tabs ends its log with
    ///   browser.tabs()           the tabs this run has, and those its tabs opened (a link to a new
    ///                            tab, window.open) — these come in the background a moment after
    ///   browser.row()            every tab open in the app, your owner's too: [{id, kind, url, title, by, stack,
    ///                            profile, active, pinned, incognito, busy}]; `by` is the agent that opened it
    ///   browser.close(tabs)      close any of them (one from browser.row() or its id, or a list) → how many
    ///   browser.ask(why)         hand the tabs to the person for a step only they do (a sign-in, a passkey,
    ///                            a code) and wait until they hand them back
    ///   console.log(...)         printed here
    ///   sleep(ms)
    ///
    /// and for each tab:
    ///
    ///   tab.goto(url)            → {url, title}; a site's address, or a mafold:// one (below)
    ///   tab.look()               → {url, title, w, h, text, items: [{ref, role, name, x, y, w, h}]}; a list
    ///                            (<select>) has its `options` too
    ///   tab.click(target)        target: a ref from the last look ("e12") or the words on the thing
    ///   tab.fill(target, text)   write over what a field holds; a date is "2026-12-31", a time "18:30"
    ///   tab.select(target, option)  pick an option of a list (<select>) by its words or value →
    ///                            {value, label}. A click doesn't open one, nor a date's calendar
    ///   tab.upload(target, file) press the thing that asks for a file (the site's button, or the field) and
    ///                            answer with `file`, the name of one given with --file, or a list of them
    ///   tab.download(target)     press the thing that downloads a file and wait for it → {name, path, size};
    ///                            {timeout: ms} for a big one (120000). Any other download is in the log
    ///   tab.login(user?)         put the login your owner's browser keeps for this site in its form →
    ///                            {site, user, filled}: you never see the password. Then press Sign in
    ///   tab.evaluate(fn, arg)    run a function in the page and get what it returns, as JSON
    ///   tab.type(text)           type where the keyboard is
    ///   tab.key(name)            Enter Tab Escape Backspace Delete ArrowUp ArrowDown ArrowLeft ArrowRight
    ///                            PageUp PageDown Home End Space
    ///   tab.scroll(by = 600)     down by that many px, a number (negative: up)
    ///   tab.wait(ms)             or tab.wait("words", {timeout: ms}) → whether the page came to say them
    ///   tab.read()               → {url, title, text}
    ///   tab.shot(name?)          → {name, w, h}; the picture is saved here
    ///   tab.cdp(method, params)  Accessibility.*, Page.getLayoutMetrics and Input.* only
    ///   tab.close()
    ///
    /// browser.open and tab.goto also take a `mafold://` address, or its
    /// https://mafold.com/open/… link: a file or a mini-app, alone in the tab,
    /// as your owner sees it. Then look, click, read and shot work as on a site:
    ///
    ///   mafold://file/<chat id>/<message id>/<n>   the nth attachment of a message, from 1
    ///   mafold://space/<group id or @name>/<path>  a file in a Space
    ///   mafold://app/<owner>/<app>[?in=<chat id>]  a mini-app your owner has added
    ///
    /// Chats, channels and Settings don't open: `mafold read` and `mafold send`
    /// are for chats. In a mini-app nothing you press spends from your owner's
    /// wallet or writes in a chat as them. A PDF is drawn as pictures: use
    /// `shot`, or read the file itself.
    ///
    /// Passwords are yours to fill, like any field:
    ///
    ///   a saved one              tab.login()
    ///   one in a connection      start the run with `--secret <connection>`; the program has it as
    ///                            secrets["<connection>"], and it is masked in all the run prints
    ///   a new account's          make it up in the program with crypto.getRandomValues, and never log or
    ///                            return it: once the site takes it the browser keeps it, and the log says
    ///                            so. No such line (a Windows app keeps none): set it from a connection
    ///
    /// Never write a password in the program itself: it is shown in the chat.
    ///
    /// A call the app refused throws an Error with a `code`: mafold (a
    /// mafold.com page signed in as the person), refused (an address or
    /// command not allowed), missing (nothing called that, no
    /// such file given, or a mafold:// address with nothing there), closed (the tab went), tabs (8 at most), ended. The program itself has no network, no
    /// Node and no windows: only its tabs.
    ///
    /// How to work there:
    ///
    ///   1. By default, work on your own in your owner's profile, signed in where they are, and
    ///      do the whole job in one tab: go from page to page in it with tab.goto(url) and tab.click.
    ///      It stays open when the program ends: your next run goes on in it with browser.resume(id)
    ///      rather than open the page again. Open a second only when you need two pages side by side,
    ///      all in one stack named for the job: browser.open(url, {stack: "Tokyo flights"}). Close
    ///      each tab you are done with. Leave open only what your owner
    ///      should see. A program that throws, or runs out of time, closes the tabs it opened that
    ///      nobody looked at. Close a tab you didn't open only when that is the job.
    ///   2. To search a site, open its front page and use its own search box, as a person does:
    ///      tab.fill("Search", "words"), then tab.key("Enter"). A search address opened straight is
    ///      what sites answer with a check. Met by one (a captcha, a code to scan), go back to the
    ///      front page and search from there; if it is still there, browser.ask("scan the code")
    ///      hands the tab to your owner. Don't give the site up before you have asked.
    ///   3. When the work could change something in their profile (signing in or out, another account
    ///      on a site they use, a cart, a site's settings), run it in a profile of your own:
    ///      `--profile own`. It is signed in nowhere until someone signs in there, and is kept
    ///      between runs.
    ///
    /// Example:
    ///
    ///   const tab = await browser.open("https://news.ycombinator.com", { stack: "Morning news" });
    ///   const page = await tab.look();
    ///   await tab.shot("front");
    ///   return page.items.filter((i) => i.role === "link").slice(0, 5).map((i) => i.name);
    #[command(verbatim_doc_comment)]
    Run {
        /// The program: a .js file on this machine, or `-` to read it from stdin.
        #[arg(required_unless_present = "code", conflicts_with = "code")]
        script: Option<String>,
        /// The program itself, instead of a file.
        #[arg(short = 'c', long)]
        code: Option<String>,
        /// `default`: your owner's. `own`: a profile of your own, made the
        /// first time you ask and kept, signed in nowhere until someone signs
        /// in there (macOS for now). Or a profile's id as the app names it
        /// (`p-` and 8 hex digits).
        #[arg(long, default_value = "default")]
        profile: String,
        /// A file on this machine the program may upload: `tab.upload` names it
        /// by its file name. Repeat for more, 20 at most.
        #[arg(long = "file", value_name = "PATH")]
        files: Vec<String>,
        /// A connection whose secret the program gets, as `secrets["<name>"]`:
        /// a password to fill. Masked in all the run prints. Repeat for more.
        #[arg(long = "secret", value_name = "CONNECTION")]
        secrets: Vec<String>,
        /// Seconds the program may take: 1–3600. Default 600.
        #[arg(long)]
        timeout: Option<u64>,
        /// Where its pictures go. Default: a folder of the run's own in the
        /// system's temp.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Print one JSON object when it ends (result, log, pictures) instead
        /// of the text as it comes.
        #[arg(long)]
        json: bool,
        /// What you need the browser for, in a sentence: on the card, when your
        /// owner hasn't allowed you yet.
        #[arg(long)]
        why: Option<String>,
    },
    /// Ask your owner to let you use the browser: the consent card, in this
    /// chat. `run` asks by itself; this is for a run on their computer from
    /// somewhere else (the `computer` connection's `browser.run`).
    Ask {
        /// Whose browser.
        user: String,
        #[arg(long, default_value = "default")]
        profile: String,
        /// What for, in a sentence.
        #[arg(long)]
        why: Option<String>,
        /// The chat to ask in. Default: this turn's.
        #[arg(long)]
        conv: Option<String>,
    },
    /// Whether the desktop app on this computer lends its browser now.
    Status,
}

/// What the app's key file says (door.ts `DoorKey`).
#[derive(Debug, Deserialize)]
pub struct DoorKey {
    #[serde(default)]
    pub v: u64,
    /// The socket's path, or the pipe's name.
    pub socket: String,
    pub token: String,
    #[serde(default)]
    pub app: String,
    /// Who the app is signed in as, when an agent is allowed on a consent card
    /// (`allowed`) rather than in the app's own dialog.
    #[serde(default)]
    pub user: Option<String>,
}

/// The mafold home: `~/.mafold`, the cli's own and the app's
/// (mafold-desktop daemon/cli.ts `cliPaths`).
fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".mafold")
}

/// What a desktop app with no browser key here means.
pub(crate) const NO_APP: &str = "the Mafold desktop app on this computer isn't lending its browser now: it does while it's open and \
signed in, for an account with agent browser runs on";

pub fn read_key(lent: Lent, path: &Path) -> Result<DoorKey> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => bail!("{}", lent.closed()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let key: DoorKey = serde_json::from_str(&text).with_context(|| format!("{} isn't the app's key", path.display()))?;
    if key.v != DOOR_VERSION {
        bail!("the desktop app speaks another version of this ({}): update the app and the cli", key.v);
    }
    Ok(key)
}

pub async fn run(cmd: BrowserCmd, client: &Client) -> Result<()> {
    match cmd {
        BrowserCmd::Run { script, code, profile, files, secrets, timeout, out, json, why } => {
            let program = read_program(code, script.as_deref())?;
            if !profile_ok(&profile) {
                bail!("--profile: `default`, `own`, or a profile's id as the app names it (p- and 8 hex digits)");
            }
            let files = whole_paths(&files)?;
            // A guest's turn never drives the owner's browser: its tabs are
            // signed in where the owner is, and the app's yes was the owner's.
            if crate::turnenv::skill_plugins().is_some() {
                bail!("this turn is a guest's: the browser here is your owner's, signed in as them, so only their turns use it");
            }
            let secrets = crate::connection::secrets_of(&client.base, &secrets).await?;
            let ticket = match read_key(Lent::Browser, &Lent::Browser.key_path())?.user {
                None => None,
                Some(user) => match allowed(client, &user, &profile, None, why.as_deref(), crate::chat::turn_conv_id()).await? {
                    Allowed::Yes(ticket) => Some(ticket),
                    Allowed::Asked => bail!("{}", ASKED),
                    Allowed::No => bail!("@{user} hasn't let you use their browser. Ask in a chat they're in: `mafold browser ask @{user} --conv <chat>`"),
                },
            };
            run_here(client, Lent::Browser, program, profile, files, secrets, timeout, out, json, ticket).await
        }
        BrowserCmd::Ask { user, profile, why, conv } => {
            if !profile_ok(&profile) {
                bail!("--profile: `default`, `own`, or a profile's id as the app names it (p- and 8 hex digits)");
            }
            let conv = conv.or_else(crate::chat::turn_conv_id).context("the ask is a card in a chat they're in: pass --conv")?;
            match allowed(client, &user, &profile, None, why.as_deref(), Some(conv)).await? {
                Allowed::Yes(_) => println!("✓ already allowed"),
                Allowed::Asked => println!("✓ asked: the card is in the chat, and you are woken with the answer"),
                Allowed::No => bail!("nobody was asked"),
            }
            Ok(())
        }
        BrowserCmd::Status => {
            match knock(client, Lent::Browser).await? {
                Ok(app) => println!("open: the desktop app {app} lends its browser on this computer"),
                Err(e) => println!("closed: {e:#}"),
            }
            Ok(())
        }
    }
}

/// The program: said on the command line, in a file, or on stdin.
pub(crate) fn read_program(code: Option<String>, script: Option<&str>) -> Result<String> {
    let program = match (code, script) {
        (Some(c), _) => c,
        (None, Some("-")) => std::io::read_to_string(std::io::stdin()).context("reading the program from stdin")?,
        (None, Some(p)) => std::fs::read_to_string(p).with_context(|| format!("reading {p}"))?,
        (None, None) => bail!("no program — give a .js file, `-` for stdin, or -c '<code>'"),
    };
    if program.trim().is_empty() {
        bail!("the program is empty");
    }
    if program.len() > MAX_PROGRAM {
        bail!("the program is {} bytes; the app takes {MAX_PROGRAM} at most", program.len());
    }
    Ok(program)
}

/// Is the door there, and does it answer? The app's version, or why not.
pub(crate) async fn knock(client: &Client, lent: Lent) -> Result<Result<String>> {
    let key = match read_key(lent, &lent.key_path()) {
        Ok(key) => key,
        Err(e) => return Ok(Err(e)),
    };
    let agent = whoami(client).await?;
    Ok(hello(lent, &key, &agent).await)
}

/// One run for whoever typed the command: printed as it comes, or as one JSON
/// object at its end.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn run_here(client: &Client, lent: Lent, program: String, profile: String, files: Vec<String>, secrets: Vec<(String, String)>, timeout: Option<u64>, out: Option<PathBuf>, json: bool, ticket: Option<String>) -> Result<()> {
    // Said before the network is asked who this is.
    read_key(lent, &lent.key_path())?;
    let agent = whoami(client).await?;
    let ask = Ask { lent, agent, program, profile, files, secrets, timeout_ms: timeout.unwrap_or(RUN_S).clamp(1, MAX_RUN_S) * 1000, out, ticket };
    if json {
        let mut said = Collected::default();
        let ended = run_to_end(&ask, &mut said).await;
        let out = said.json(&ended);
        println!("{}", serde_json::to_string_pretty(&out)?);
        // Said once, in the JSON: only the exit code says it again.
        if out["ok"] != json!(true) {
            std::process::exit(1);
        }
        return Ok(());
    }
    match run_to_end(&ask, &mut Printed::default()).await? {
        // One line, marked: a log line can't pass for it.
        Ended::Done(v) => println!("result: {}", serde_json::to_string(&v)?),
        Ended::Failed { error, message } => bail!("{}", failure_text(&error, message.as_deref())),
        Ended::Restarts => bail!("{RESTARTS}"),
    }
    Ok(())
}

/// One run, start to end, as one JSON answer (`--json`'s shape) — for the
/// `computer` connection's `browser.run` (computer.rs), which asks as the
/// agent the api names rather than as this process.
pub(crate) async fn run_collected(ask: Ask) -> Value {
    let mut said = Collected::default();
    let ended = run_to_end(&ask, &mut said).await;
    said.json(&ended)
}

async fn run_to_end(ask: &Ask, hear: &mut dyn Hear) -> Result<Ended> {
    if ask.secrets.is_empty() {
        return run_through(&ask.lent.key_path(), BACK, ask, hear).await;
    }
    let hide: Vec<String> = ask.secrets.iter().map(|(_, v)| v.clone()).collect();
    let ended = run_through(&ask.lent.key_path(), BACK, ask, &mut Masked { hear, hide: &hide }).await?;
    Ok(match ended {
        Ended::Done(mut v) => {
            crate::conceal::scrub_with(&mut v, &hide);
            Ended::Done(v)
        }
        Ended::Failed { error, message } => Ended::Failed { error, message: message.map(|m| Concealer::mask_text(&m, &hide)) },
        Ended::Restarts => Ended::Restarts,
    })
}

/// A run that was given secrets, heard with every one of them masked: what it
/// logs is posted to the chat.
struct Masked<'a> {
    hear: &'a mut dyn Hear,
    hide: &'a [String],
}

impl Hear for Masked<'_> {
    fn run(&mut self, run: &str) {
        self.hear.run(run);
    }
    fn log(&mut self, text: &str) {
        self.hear.log(&Concealer::mask_text(text, self.hide));
    }
    fn state(&mut self, state: &str, why: Option<&str>) {
        self.hear.state(state, why.map(|w| Concealer::mask_text(w, self.hide)).as_deref());
    }
    fn shot(&mut self, name: &str, path: &Path) {
        self.hear.shot(name, path);
    }
    fn again(&mut self) {
        self.hear.again();
    }
}

/// The program with its `secrets`, on its first line so that an error's line
/// numbers stay its own. Without any it is as it was written.
fn with_secrets(program: &str, secrets: &[(String, String)]) -> String {
    if secrets.is_empty() {
        return program.to_string();
    }
    let map: serde_json::Map<String, Value> = secrets.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    format!("const secrets = Object.freeze({}); {program}", Value::Object(map))
}

/// One run, through the restart macOS asks of the app when its person turns
/// on a setting a computer run needs (`Ended::Restarts`): nothing was done in
/// any app by then, so the program starts again from the top once the app is
/// back, with a new key.
async fn run_through(key_path: &Path, back: Duration, ask: &Ask, hear: &mut dyn Hear) -> Result<Ended> {
    let mut key = read_key(ask.lent, key_path)?;
    // One for each of the two settings, and one to spare.
    for _ in 0..MAX_RESTARTS {
        match talk_to(&key, ask, hear).await? {
            Ended::Restarts => {}
            ended => return Ok(ended),
        }
        hear.again();
        let until = Instant::now() + back;
        key = loop {
            // The old key can outlive an app that was killed: only a new one is it back.
            if let Ok(k) = read_key(ask.lent, key_path) {
                if k.token != key.token {
                    break k;
                }
            }
            if Instant::now() >= until {
                bail!("{RESTARTS}");
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        };
    }
    talk_to(&key, ask, hear).await
}

/// Nothing ran: the card went up instead.
const ASKED: &str = "not allowed yet, so nothing ran. The card that asks is in the chat now: end your turn, and once it is answered \
you are woken and run this again";

/// What the server says of a run before it starts.
pub(crate) enum Allowed {
    /// A ticket for the app, good once.
    Yes(String),
    /// The consent card is up.
    Asked,
    /// Not allowed, and nobody was asked.
    No,
}

/// May this identity, or `agent` of the person whose session this is, use
/// `user`'s browser? With a chat and no yes yet, the card goes up there.
pub(crate) async fn allowed(client: &Client, user: &str, profile: &str, agent: Option<&str>, why: Option<&str>, conv: Option<String>) -> Result<Allowed> {
    let mut body = json!({ "user": user, "profile": profile, "agent": agent, "why": why, "conversation_id": conv });
    for (field, id) in conv.as_deref().map(crate::chat::card_place).unwrap_or_default() {
        body[field] = json!(id);
    }
    let r = client.call("browserAsk", body).await?;
    Ok(match r["ticket"].as_str() {
        Some(t) if r["granted"] == json!(true) => Allowed::Yes(t.to_string()),
        _ if r["requested"] == json!(true) => Allowed::Asked,
        _ => Allowed::No,
    })
}

/// Who knocks: this identity's username (an agent's `owner:name`).
async fn whoami(client: &Client) -> Result<String> {
    let me = client.me().await.context("asking the server who this is")?;
    me["username"].as_str().map(str::to_string).context("getMe returned no username")
}

pub(crate) fn profile_ok(p: &str) -> bool {
    p == "default" || p == OWN_PROFILE || (p.len() == 10 && p.starts_with("p-") && p[2..].chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()))
}

/// The files a run is given, as the app takes them: whole paths of files that
/// are there, `~/` for the home.
pub(crate) fn whole_paths(files: &[String]) -> Result<Vec<String>> {
    if files.len() > MAX_FILES {
        bail!("{} files; a run takes {MAX_FILES} at most", files.len());
    }
    files
        .iter()
        .map(|f| {
            let path = std::path::absolute(crate::harness::expand_home(f)).with_context(|| format!("the file {f}"))?;
            let meta = std::fs::metadata(&path).with_context(|| format!("the file {}", path.display()))?;
            if !meta.is_file() {
                bail!("{} isn't a file", path.display());
            }
            path.to_str().map(str::to_string).with_context(|| format!("{} isn't a name the app can read", path.display()))
        })
        .collect()
}

/// One run, as asked for.
pub struct Ask {
    pub lent: Lent,
    pub agent: String,
    pub program: String,
    pub profile: String,
    /// Whole paths (`whole_paths`).
    pub files: Vec<String>,
    /// Connections' secrets by name, for the program (`with_secrets`), masked
    /// in what it says (`Masked`).
    pub secrets: Vec<(String, String)>,
    pub timeout_ms: u64,
    pub out: Option<PathBuf>,
    /// The server's word that the person allowed this (`allowed`).
    pub ticket: Option<String>,
}

/// How a run ended, past what it said on the way.
#[derive(Debug, PartialEq)]
pub enum Ended {
    Done(Value),
    Failed { error: String, message: Option<String> },
    /// The app went while its person was turning on the macOS settings the run
    /// waits for (`settings` on the state): macOS restarts it for them.
    Restarts,
}

/// What a run says on its way, as it comes.
pub trait Hear: Send {
    fn run(&mut self, _run: &str) {}
    fn log(&mut self, text: &str);
    fn state(&mut self, state: &str, why: Option<&str>);
    fn shot(&mut self, name: &str, path: &Path);
    /// The app restarts, and the program starts again from the top.
    fn again(&mut self);
}

/// Text as it comes: the log on stdout, the pauses on stderr.
#[derive(Default)]
struct Printed {
    paused: bool,
}

impl Hear for Printed {
    fn log(&mut self, text: &str) {
        println!("{text}");
        let _ = std::io::stdout().flush();
    }
    fn state(&mut self, state: &str, why: Option<&str>) {
        match state {
            "needs-you" => {
                self.paused = true;
                eprintln!("⏸ waiting for the person: {} — the program goes on once they hand it back", why.filter(|w| !w.is_empty()).unwrap_or("a step only they do"));
            }
            "yours" => {
                self.paused = true;
                eprintln!("⏸ the person took over — the program goes on once they hand it back");
            }
            "working" if self.paused => {
                self.paused = false;
                eprintln!("▶ handed back");
            }
            _ => {}
        }
    }
    fn shot(&mut self, name: &str, path: &Path) {
        println!("shot {name}: {}", path.display());
    }
    fn again(&mut self) {
        self.paused = false;
        eprintln!("↻ Mafold restarts for the macOS setting — the program starts again from the top once it is back");
    }
}

/// Everything, for `--json`.
#[derive(Default)]
struct Collected {
    run: String,
    log: Vec<String>,
    shots: Vec<(String, PathBuf)>,
    asked: Vec<String>,
}

impl Hear for Collected {
    fn run(&mut self, run: &str) {
        self.run = run.to_string();
    }
    fn log(&mut self, text: &str) {
        self.log.push(text.to_string());
    }
    fn state(&mut self, state: &str, why: Option<&str>) {
        if state == "needs-you" {
            self.asked.push(why.unwrap_or("").to_string());
        }
    }
    fn shot(&mut self, name: &str, path: &Path) {
        self.shots.push((name.to_string(), path.to_path_buf()));
    }
    /// What it said the first time, it says again.
    fn again(&mut self) {
        self.log.clear();
        self.shots.clear();
    }
}

impl Collected {
    fn json(&self, ended: &Result<Ended>) -> Value {
        let shots: Vec<Value> = self.shots.iter().map(|(n, p)| json!({ "name": n, "path": p.display().to_string() })).collect();
        let mut out = json!({ "run": self.run, "log": self.log, "shots": shots });
        if !self.asked.is_empty() {
            out["asked"] = json!(self.asked);
        }
        match ended {
            Ok(Ended::Done(v)) => {
                out["ok"] = json!(true);
                out["value"] = v.clone();
            }
            Ok(Ended::Failed { error, message }) => {
                out["ok"] = json!(false);
                out["error"] = json!(error);
                out["message"] = json!(failure_text(error, message.as_deref()));
            }
            Ok(Ended::Restarts) => {
                out["ok"] = json!(false);
                out["error"] = json!("closed");
                out["message"] = json!(RESTARTS);
            }
            Err(e) => {
                out["ok"] = json!(false);
                out["error"] = json!("door");
                out["message"] = json!(format!("{e:#}"));
            }
        }
        out
    }
}

/// A run that ended without a value, in words an agent acts on.
pub fn failure_text(error: &str, message: Option<&str>) -> String {
    let why = match error {
        "denied" => "your owner hasn't allowed it".to_string(),
        "timeout" => "the program took longer than --timeout".to_string(),
        "stopped" => "stopped: the person pressed Stop, or this command ended".to_string(),
        "closed" => "the app stopped lending this (closed, or signed out)".to_string(),
        "program" => "the program threw".to_string(),
        "crashed" => "the program's page crashed".to_string(),
        other => other.to_string(),
    };
    match message.filter(|m| !m.is_empty()) {
        Some(m) => format!("{why}: {m}"),
        None => why,
    }
}

/// Knock: the app's version, or why not.
async fn hello(lent: Lent, key: &DoorKey, agent: &str) -> Result<String> {
    #[cfg(unix)]
    {
        let s = tokio::net::UnixStream::connect(&key.socket).await.map_err(|_| anyhow!("{}", lent.closed()))?;
        let (r, mut w) = tokio::io::split(s);
        let mut lines = BufReader::new(r).lines();
        say_hello(&mut lines, &mut w, key, agent).await
    }
    #[cfg(windows)]
    {
        let s = tokio::net::windows::named_pipe::ClientOptions::new().open(&key.socket).map_err(|_| anyhow!("{}", lent.closed()))?;
        let (r, mut w) = tokio::io::split(s);
        let mut lines = BufReader::new(r).lines();
        say_hello(&mut lines, &mut w, key, agent).await
    }
}

async fn talk_to(key: &DoorKey, ask: &Ask, hear: &mut dyn Hear) -> Result<Ended> {
    #[cfg(unix)]
    let s = tokio::net::UnixStream::connect(&key.socket).await.map_err(|_| anyhow!("{}", ask.lent.closed()))?;
    #[cfg(windows)]
    let s = tokio::net::windows::named_pipe::ClientOptions::new().open(&key.socket).map_err(|_| anyhow!("{}", ask.lent.closed()))?;
    talk(s, key, ask, hear).await
}

async fn say_hello<R, W>(lines: &mut tokio::io::Lines<BufReader<R>>, w: &mut W, key: &DoorKey, agent: &str) -> Result<String>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    send(w, &json!({ "op": "hello", "v": DOOR_VERSION, "token": key.token, "agent": agent })).await?;
    let Some(line) = lines.next_line().await? else { bail!("the desktop app closed the door: it may have just quit, try again") };
    let ev: Value = serde_json::from_str(&line).context("the app said something else")?;
    match ev["ev"].as_str() {
        Some("hello") => Ok(ev["app"].as_str().unwrap_or(&key.app).to_string()),
        Some("error") => bail!("the app didn't let this in: its key changed, try again"),
        _ => bail!("the app said something else: {line}"),
    }
}

async fn send<W: AsyncWrite + Unpin>(w: &mut W, frame: &Value) -> Result<()> {
    let mut line = serde_json::to_vec(frame)?;
    line.push(b'\n');
    w.write_all(&line).await.context("the app went")?;
    w.flush().await.context("the app went")?;
    Ok(())
}

/// One run over one connection, start to end.
pub async fn talk<S>(stream: S, key: &DoorKey, ask: &Ask, hear: &mut dyn Hear) -> Result<Ended>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (r, mut w) = tokio::io::split(stream);
    let mut lines = BufReader::new(r).lines();
    say_hello(&mut lines, &mut w, key, &ask.agent).await?;
    send(&mut w, &json!({ "op": "run", "id": RUN_ID, "program": with_secrets(&ask.program, &ask.secrets), "profile": ask.profile, "files": ask.files, "timeout_ms": ask.timeout_ms, "ticket": ask.ticket })).await?;
    let mut run = String::new();
    let mut out: Option<PathBuf> = None;
    let mut names: Vec<String> = Vec::new();
    // It waits for the macOS settings, and has touched no app yet (the app
    // says so): if the app goes now, macOS restarts it for them.
    let mut settings = false;
    loop {
        let line = match lines.next_line().await {
            Ok(Some(line)) => line,
            Ok(None) | Err(_) if settings => return Ok(Ended::Restarts),
            Ok(None) => break,
            Err(e) => return Err(e.into()),
        };
        let ev: Value = match serde_json::from_str(&line) {
            Ok(ev) => ev,
            // Never skipped in silence: a `done` nobody heard left the run
            // «running» for good (12-23: half an emoji, from apps before
            // `eventLine`). The app writes `ev` first. Anything else is noted
            // in the log, and the run goes on: leaving would stop it.
            Err(e) if run.is_empty() => bail!("the app's answer to the run can't be read ({e})"),
            Err(e) if line.starts_with(r#"{"ev":"done""#) => bail!(
                "the program ended, but its answer can't be read ({e}). It did run: look at what it changed before running it again. \
                 Text cut in the middle of an emoji does this: call .toWellFormed() on it, or update the Mafold app on this computer"
            ),
            Err(e) => {
                hear.log(&format!("[mafold: a line from the app couldn't be read, so it is missing here: {e}]"));
                continue;
            }
        };
        let mine = |ev: &Value| !run.is_empty() && ev["run"].as_str() == Some(run.as_str());
        match ev["ev"].as_str() {
            Some("run") if ev["id"].as_str() == Some(RUN_ID) => {
                // An app from before uploads doesn't say how many files it
                // took. Leaving stops the run.
                if !ask.files.is_empty() && ev["files"].as_u64() != Some(ask.files.len() as u64) {
                    bail!("the desktop app here is too old to upload files: update Mafold on this computer");
                }
                run = ev["run"].as_str().unwrap_or_default().to_string();
                hear.run(&run);
            }
            Some("error") => match ev["error"].as_str() {
                Some("busy") => bail!("the app is running as many programs as it runs at once: try again when one ends"),
                // `frame`: an app from before agents had profiles of their own.
                Some("profile" | "frame") if ask.profile == OWN_PROFILE => bail!(
                    "the desktop app here can't give you a profile of your own: it needs macOS and the latest Mafold app. \
                     Nothing ran. Ask your owner before doing this work in their profile"
                ),
                Some("profile") => bail!("the app has no profile `{}`", ask.profile),
                Some(other) => bail!("the app refused the run ({other})"),
                None => bail!("the app refused the run"),
            },
            Some("log") if mine(&ev) => hear.log(ev["text"].as_str().unwrap_or_default()),
            Some("state") if mine(&ev) => {
                settings = ev["settings"].as_bool() == Some(true);
                hear.state(ev["state"].as_str().unwrap_or_default(), ev["why"].as_str());
            }
            Some("shot") if mine(&ev) => {
                let jpeg = base64::engine::general_purpose::STANDARD
                    .decode(ev["jpeg"].as_str().unwrap_or_default())
                    .context("a picture that isn't one")?;
                let dir = match &out {
                    Some(d) => d.clone(),
                    None => {
                        let d = ask.out.clone().unwrap_or_else(|| std::env::temp_dir().join(format!("mafold-{}", ask.lent.name())).join(run.get(..8).unwrap_or(&run)));
                        std::fs::create_dir_all(&d).with_context(|| format!("making {}", d.display()))?;
                        out = Some(d.clone());
                        d
                    }
                };
                let name = shot_file(ev["name"].as_str().unwrap_or_default(), &mut names);
                let path = dir.join(&name);
                std::fs::write(&path, jpeg).with_context(|| format!("saving {}", path.display()))?;
                hear.shot(name.trim_end_matches(".jpg"), &path);
            }
            Some("done") if mine(&ev) && settings && ev["error"].as_str() == Some("closed") => return Ok(Ended::Restarts),
            Some("done") if mine(&ev) => {
                return Ok(if ev["ok"].as_bool() == Some(true) {
                    Ended::Done(ev.get("value").cloned().unwrap_or(Value::Null))
                } else {
                    Ended::Failed {
                        error: ev["error"].as_str().unwrap_or("failed").to_string(),
                        message: ev["message"].as_str().map(str::to_string),
                    }
                });
            }
            _ => {}
        }
    }
    bail!("the app went before the program ended (it quit, or its owner signed out)")
}

/// A picture's file name: its name as the program gave it (the app keeps it
/// to `[A-Za-z0-9._-]`), once — a name given twice gets a number.
fn shot_file(name: &str, taken: &mut Vec<String>) -> String {
    let base: String = name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')).take(64).collect();
    let base = if base.is_empty() || base.starts_with('.') { format!("shot-{}", taken.len() + 1) } else { base };
    let mut file = format!("{base}.jpg");
    let mut n = 2;
    while taken.contains(&file) {
        file = format!("{base}-{n}.jpg");
        n += 1;
    }
    taken.push(file.clone());
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_the_apps_names() {
        assert!(profile_ok("default"));
        assert!(profile_ok("p-0a1b2c3d"));
        assert!(profile_ok("own"));
        for bad in ["", "p-0A1B2C3D", "p-123", "p-0a1b2c3d4", "../x", "Default"] {
            assert!(!profile_ok(bad), "{bad}");
        }
    }

    #[test]
    fn a_file_is_named_whole_and_is_there() {
        let dir = std::env::temp_dir().join(format!("mafold-files-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.zip");
        std::fs::write(&file, b"zip").unwrap();
        let said = file.to_str().unwrap().to_string();
        assert_eq!(whole_paths(std::slice::from_ref(&said)).unwrap(), vec![said.clone()]);
        assert!(whole_paths(&[dir.to_str().unwrap().into()]).unwrap_err().to_string().contains("isn't a file"));
        assert!(whole_paths(&[dir.join("no.zip").to_str().unwrap().into()]).is_err());
        assert!(whole_paths(&vec![said; MAX_FILES + 1]).unwrap_err().to_string().contains("at most"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shot_keeps_its_name_once() {
        let mut taken = Vec::new();
        assert_eq!(shot_file("front", &mut taken), "front.jpg");
        assert_eq!(shot_file("front", &mut taken), "front-2.jpg");
        assert_eq!(shot_file("", &mut taken), "shot-3.jpg");
        // Never a path: what isn't a name's goes, and a name left starting
        // with a dot is no name.
        assert_eq!(shot_file("../../etc/x", &mut taken), "shot-4.jpg");
    }

    #[test]
    fn a_missing_key_says_the_app_isnt_lending() {
        let dir = std::env::temp_dir().join(format!("mafold-door-test-{}", std::process::id()));
        for (lent, says) in [(Lent::Browser, "isn't lending its browser"), (Lent::Computer, "isn't lending the apps")] {
            let err = read_key(lent, &dir.join(lent.file())).unwrap_err();
            assert!(format!("{err:#}").contains(says), "{err:#}");
        }
    }

    #[test]
    fn failures_say_what_to_do() {
        assert_eq!(failure_text("denied", None), "your owner hasn't allowed it");
        assert_eq!(failure_text("program", Some("TypeError: x")), "the program threw: TypeError: x");
        assert_eq!(failure_text("weird", Some("m")), "weird: m");
    }

    /// The app's half of the wire, played: hello, the run, a log, a pause, a
    /// picture, and its end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_run_from_hello_to_its_value() {
        use tokio::io::AsyncBufReadExt as _;
        let dir = std::env::temp_dir().join(format!("mafold-browser-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("door.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let token = "a".repeat(64);
        let app = tokio::spawn({
            let token = token.clone();
            async move {
                let (s, _) = listener.accept().await.unwrap();
                let (r, mut w) = tokio::io::split(s);
                let mut lines = BufReader::new(r).lines();
                let hello: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(hello["token"], json!(token));
                assert_eq!(hello["agent"], json!("ops:claude-code"));
                let say = |v: Value| format!("{v}\n");
                w.write_all(say(json!({"ev": "hello", "v": 1, "app": "1.2.3"})).as_bytes()).await.unwrap();
                let run: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(run["op"], json!("run"));
                assert_eq!(run["profile"], json!("default"));
                assert_eq!(run["timeout_ms"], json!(5000));
                assert_eq!(run["files"], json!(["/tmp/a.zip"]));
                let id = "11111111-2222-3333-4444-555555555555";
                let jpeg = base64::engine::general_purpose::STANDARD.encode([0xff, 0xd8, 0xff, 0xd9]);
                let frames = [
                    json!({"ev": "run", "id": run["id"], "run": id, "files": 1}),
                    json!({"ev": "state", "run": id, "state": "working"}),
                    json!({"ev": "log", "run": "someone-else", "text": "not mine"}),
                    json!({"ev": "log", "run": id, "text": "looked"}),
                    json!({"ev": "state", "run": id, "state": "needs-you", "why": "your passkey"}),
                    json!({"ev": "state", "run": id, "state": "working"}),
                    json!({"ev": "shot", "run": id, "name": "front", "jpeg": jpeg}),
                    json!({"ev": "done", "run": id, "ok": true, "value": {"links": 5}}),
                ];
                for f in frames {
                    w.write_all(say(f).as_bytes()).await.unwrap();
                }
            }
        });
        let key = DoorKey { v: 1, socket: sock.display().to_string(), token, app: String::new(), user: None };
        let ask = Ask { lent: Lent::Browser, agent: "ops:claude-code".into(), program: "return 1".into(), profile: "default".into(), files: vec!["/tmp/a.zip".into()], secrets: vec![], timeout_ms: 5000, out: Some(dir.join("out")), ticket: None };
        let mut said = Collected::default();
        let ended = talk_to(&key, &ask, &mut said).await.unwrap();
        app.await.unwrap();
        assert_eq!(ended, Ended::Done(json!({"links": 5})));
        assert_eq!(said.log, vec!["looked".to_string()]);
        assert_eq!(said.asked, vec!["your passkey".to_string()]);
        assert_eq!(said.shots.len(), 1);
        assert_eq!(std::fs::read(&said.shots[0].1).unwrap(), vec![0xff, 0xd8, 0xff, 0xd9]);
        assert!(said.shots[0].1.ends_with("out/front.jpg"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The app refuses: the agent hears what to do, not a protocol word.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_busy_app_says_try_again() {
        let dir = std::env::temp_dir().join(format!("mafold-browser-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("door.sock");
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let app = tokio::spawn(async move {
            let (s, _) = listener.accept().await.unwrap();
            let (r, mut w) = tokio::io::split(s);
            let mut lines = BufReader::new(r).lines();
            lines.next_line().await.unwrap();
            w.write_all(b"{\"ev\":\"hello\",\"v\":1,\"app\":\"1\"}\n").await.unwrap();
            lines.next_line().await.unwrap();
            w.write_all(b"{\"ev\":\"error\",\"error\":\"busy\",\"id\":\"cli\"}\n").await.unwrap();
        });
        let key = DoorKey { v: 1, socket: sock.display().to_string(), token: "b".repeat(64), app: String::new(), user: None };
        let ask = Ask { lent: Lent::Browser, agent: "ops:claude-code".into(), program: "return 1".into(), profile: "default".into(), files: vec![], secrets: vec![], timeout_ms: 1000, out: None, ticket: None };
        let err = talk_to(&key, &ask, &mut Collected::default()).await.unwrap_err();
        app.await.unwrap();
        assert!(format!("{err:#}").contains("try again when one ends"), "{err:#}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A connection's secret goes into the program on its first line, and no
    /// spelling of it comes back out in what the run says.
    #[tokio::test]
    async fn a_secret_reaches_the_program_and_never_the_chat() {
        assert_eq!(with_secrets("return 1", &[]), "return 1");
        let given = vec![("db-password".to_string(), "p\"w\n-1234".to_string())];
        let program = with_secrets("one\ntwo", &given);
        assert_eq!(program, "const secrets = Object.freeze({\"db-password\":\"p\\\"w\\n-1234\"}); one\ntwo");

        let hide = vec!["hunter2secret".to_string()];
        let mut said = Collected::default();
        {
            let mut masked = Masked { hear: &mut said, hide: &hide };
            masked.log("typed hunter2secret there");
            masked.state("needs-you", Some("use hunter2secret"));
        }
        let all = format!("{:?} {:?}", said.log, said.asked);
        assert!(!all.contains("hunter2secret"), "{all}");
        assert!(all.contains("typed ") && all.contains(crate::conceal::MASK), "{all}");
    }

    /// Half an emoji, as apps before `eventLine` send it: a log line is noted
    /// and the run goes on; the end is an error, never a wait without end.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_line_that_cant_be_read_is_said() {
        let (app, cli) = tokio::io::duplex(4096);
        // Held open past `done`, as the app holds it: only the line ends this.
        let (r, mut w) = tokio::io::split(app);
        let lines = [
            r#"{"ev":"hello","v":1,"app":"1"}"#,
            r#"{"ev":"run","id":"cli","run":"r1"}"#,
            r#"{"ev":"log","run":"r1","text":"cut \ud83d"}"#,
            r#"{"ev":"log","run":"r1","text":"whole"}"#,
            r#"{"ev":"done","run":"r1","ok":true,"value":"cut \ud83d"}"#,
        ];
        w.write_all(format!("{}\n", lines.join("\n")).as_bytes()).await.unwrap();
        let key = DoorKey { v: 1, socket: String::new(), token: "c".repeat(64), app: String::new(), user: None };
        let ask = Ask { lent: Lent::Browser, agent: "ops:claude-code".into(), program: "return 1".into(), profile: "default".into(), files: vec![], secrets: vec![], timeout_ms: 1000, out: None, ticket: None };
        let mut said = Collected::default();
        let ended = tokio::time::timeout(std::time::Duration::from_secs(5), talk(cli, &key, &ask, &mut said)).await.expect("it waited for good");
        let err = format!("{:#}", ended.unwrap_err());
        assert!(err.contains("the program ended, but its answer can't be read"), "{err}");
        assert_eq!(said.log.len(), 2, "{:?}", said.log);
        assert!(said.log[0].contains("couldn't be read"), "{:?}", said.log);
        assert_eq!(said.log[1], "whole");
        drop((r, w));
    }

    /// One life of the app for `run_through`: a door and its key, one run's
    /// frames, then gone.
    #[cfg(unix)]
    async fn one_life(dir: &Path, n: usize, frames: &[Value]) {
        let sock = dir.join(format!("door-{n}.sock"));
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let key = json!({ "v": 1, "socket": sock.display().to_string(), "token": n.to_string().repeat(64), "app": "1" });
        std::fs::write(dir.join("key.json"), key.to_string()).unwrap();
        let (s, _) = listener.accept().await.unwrap();
        let (r, mut w) = tokio::io::split(s);
        let mut lines = BufReader::new(r).lines();
        lines.next_line().await.unwrap();
        w.write_all(b"{\"ev\":\"hello\",\"v\":1,\"app\":\"1\"}\n").await.unwrap();
        lines.next_line().await.unwrap();
        for f in frames {
            w.write_all(format!("{f}\n").as_bytes()).await.unwrap();
        }
    }

    #[cfg(unix)]
    async fn through(name: &str, lives: Vec<Vec<Value>>) -> (Result<Ended>, Collected) {
        let dir = std::env::temp_dir().join(format!("mafold-restart-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let app = tokio::spawn({
            let dir = dir.clone();
            async move {
                for (n, frames) in lives.iter().enumerate() {
                    one_life(&dir, n + 1, frames).await;
                }
            }
        });
        while !dir.join("key.json").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let ask = Ask { lent: Lent::Computer, agent: "ops:claude-code".into(), program: "return 1".into(), profile: "default".into(), files: vec![], secrets: vec![], timeout_ms: 1000, out: None, ticket: None };
        let mut said = Collected::default();
        let ended = run_through(&dir.join("key.json"), Duration::from_millis(900), &ask, &mut said).await;
        app.abort();
        let _ = std::fs::remove_dir_all(&dir);
        (ended, said)
    }

    /// macOS restarts the app for a setting the run waits for: the program is
    /// handed over again to the app that comes back. Whether the app said so
    /// (`closed`) or just went.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_restart_for_the_settings_starts_the_program_again() {
        let run = || json!({"ev": "run", "id": "cli", "run": "r"});
        let waits = || json!({"ev": "state", "run": "r", "state": "needs-you", "why": "turn on", "settings": true});
        let log = |t: &str| json!({"ev": "log", "run": "r", "text": t});
        let closed = || json!({"ev": "done", "run": "r", "ok": false, "error": "closed"});
        let done = || json!({"ev": "done", "run": "r", "ok": true, "value": 7});
        let (ended, said) = through("back", vec![vec![run(), log("one"), waits()], vec![run(), waits(), closed()], vec![run(), log("one"), done()]]).await;
        assert_eq!(ended.unwrap(), Ended::Done(json!(7)));
        assert_eq!(said.log, vec!["one".to_string()]);

        // Not back in time: said, with what to do.
        let (ended, _) = through("never", vec![vec![run(), waits()]]).await;
        assert!(format!("{:#}", ended.unwrap_err()).contains("ask your owner to open Mafold"));

        // The settings are done with, or the run never asked for them: what it
        // did may be half done, so it isn't started again.
        let works = json!({"ev": "state", "run": "r", "state": "working"});
        let (ended, _) = through("went", vec![vec![run(), waits(), works], vec![run(), done()]]).await;
        assert!(format!("{:#}", ended.unwrap_err()).contains("the app went before the program ended"));
        let (ended, _) = through("closed", vec![vec![run(), closed()], vec![run(), done()]]).await;
        assert_eq!(ended.unwrap(), Ended::Failed { error: "closed".into(), message: None });
        // A no in the panel is a no.
        let denied = json!({"ev": "done", "run": "r", "ok": false, "error": "denied", "message": "m"});
        let (ended, _) = through("no", vec![vec![run(), waits(), denied], vec![run(), done()]]).await;
        assert_eq!(ended.unwrap(), Ended::Failed { error: "denied".into(), message: Some("m".into()) });
    }
}
