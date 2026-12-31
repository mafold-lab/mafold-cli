//! The chats a person had in Codex, read out of its own files on this computer.
//!
//! Codex keeps each chat (a "thread") as a rollout: one JSON line per event,
//! under `$CODEX_HOME/sessions/<y>/<m>/<d>/rollout-<time>-<id>.jsonl`, the
//! older ones compressed (`.jsonl.zst`). Three vintages of it are on people's
//! disks, and one chat may hold two of them, so what counts is decided turn by
//! turn:
//!
//! - now: `item_completed` events, one per thing done, each whole;
//! - before: the messages as items, the commands only as the model's calls
//!   (`function_call`, `custom_tool_call`) and their outputs;
//! - first: `user_message` / `agent_message` events and nothing else.
//!
//! Only a person's own chats are listed: a run started by a script (`exec`) or
//! by another agent (a subagent) is nobody's conversation.

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{json, Value};

/// The tool, as people know it: what an imported message says it came from.
pub const SOURCE: &str = "Codex";

/// How many chats a card lists, newest first.
pub const MAX_LISTED: usize = 200;
/// The first thing said is within the first lines; past this a file has none.
const HEAD_BYTES: u64 = 4 * 1024 * 1024;
const TITLE_CHARS: usize = 60;
/// A chat still being written to: its last, unfinished turn is not a turn yet.
const LIVE_SECS: u64 = 30 * 60;

#[derive(Debug, Clone, PartialEq)]
pub struct Listed {
    pub id: String,
    pub title: String,
    /// The folder it ran in.
    pub cwd: String,
    /// Unix seconds.
    pub updated: i64,
    pub path: PathBuf,
}

impl Listed {
    /// What its folder is called: chats of one project go together. A chat in
    /// the home folder itself is about none.
    pub fn project(&self) -> String {
        let home = crate::platform::home_dir();
        if self.cwd.is_empty() || home.is_some_and(|h| h == Path::new(&self.cwd)) {
            return String::new();
        }
        self.cwd.trim_end_matches(['/', '\\']).rsplit(['/', '\\']).next().unwrap_or("").to_string()
    }
}

/// A picture in what the person said: a file here, or its bytes in the line.
#[derive(Debug, Clone, PartialEq)]
pub enum Picture {
    Path(PathBuf),
    Bytes(Vec<u8>),
}

/// One thing in a reply, in the order it happened.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Say(String),
    /// `name` and `input` are the transcript's vocabulary (`Bash`, `apply_patch`, …).
    Did { name: String, input: Value, out: Option<String> },
    /// It asked, and what the person answered, when they did.
    Asked { question: String, options: Vec<String>, answer: Option<String> },
    /// The person spoke again while it worked.
    Steer(String),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Turn {
    /// Its place in the chat: with the thread's id, its name for good.
    pub n: usize,
    pub said: String,
    pub pictures: Vec<Picture>,
    pub asked_at: String,
    pub steps: Vec<Step>,
    pub ended_at: String,
    pub took_ms: Option<f64>,
    /// Stopped before it was done.
    pub stopped: bool,
}

// ── the files ───────────────────────────────────────────────────────────────

/// Where Codex keeps its state: `$CODEX_HOME`, else `~/.codex`.
pub fn home() -> PathBuf {
    std::env::var("CODEX_HOME").ok().filter(|h| !h.is_empty()).map(PathBuf::from).unwrap_or_else(|| {
        crate::platform::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".codex")
    })
}

fn open(path: &Path) -> Result<Box<dyn BufRead>> {
    let f = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    if path.extension().is_some_and(|e| e == "zst") {
        let z = ruzstd::decoding::StreamingDecoder::new(BufReader::new(f)).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        return Ok(Box::new(BufReader::new(z)));
    }
    Ok(Box::new(BufReader::new(f)))
}

fn rollouts(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() && depth < 4 {
            rollouts(&p, depth + 1, out);
        } else if name.starts_with("rollout-") && (name.ends_with(".jsonl") || name.ends_with(".jsonl.zst")) {
            out.push(p);
        }
    }
}

/// `rollout-2026-07-18T09-27-48-<uuid>.jsonl[.zst]` → the thread's id.
fn id_of(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    let stem = name.strip_suffix(".zst").unwrap_or(name).strip_suffix(".jsonl")?;
    stem.len().checked_sub(36).and_then(|i| stem.get(i..)).filter(|s| s.matches('-').count() == 4).map(str::to_string)
}

/// Codex's own names for its chats (`session_index.jsonl`, the last line of an
/// id wins) and when each last moved.
fn index(home: &Path) -> HashMap<String, (String, i64)> {
    let mut out = HashMap::new();
    for l in std::fs::read_to_string(home.join("session_index.jsonl")).unwrap_or_default().lines() {
        let Ok(v) = serde_json::from_str::<Value>(l) else { continue };
        if let Some(id) = v["id"].as_str() {
            let name = v["thread_name"].as_str().unwrap_or("").trim().to_string();
            out.insert(id.to_string(), (name, secs(v["updated_at"].as_str().unwrap_or("")).unwrap_or(0)));
        }
    }
    out
}

fn secs(rfc3339: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(rfc3339).ok().map(|t| t.timestamp())
}

fn modified(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

/// Every chat a person had here, newest first.
pub fn list(home: &Path) -> Vec<Listed> {
    let names = index(home);
    let mut files = Vec::new();
    rollouts(&home.join("sessions"), 0, &mut files);
    let mut seen = HashSet::new();
    let mut found: Vec<(i64, String, PathBuf)> = files
        .into_iter()
        .filter_map(|p| {
            let id = id_of(&p)?;
            // The index says when a chat moved. Compressing one touches its
            // file, so the file's own time stands in only without a line there.
            let at = names.get(&id).map(|(_, at)| *at).filter(|at| *at > 0).unwrap_or_else(|| modified(&p));
            Some((at, id, p))
        })
        .collect();
    found.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let mut out = Vec::new();
    for (updated, id, path) in found {
        if out.len() == MAX_LISTED {
            break;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let Some((cwd, first)) = head(&path) else { continue };
        let named = names.get(&id).map(|(n, _)| n.clone()).filter(|n| !n.is_empty());
        out.push(Listed { id, title: title(&named.unwrap_or(first)), cwd, updated, path });
    }
    out
}

/// Is there one at all? What decides whether an agent's first message offers
/// them, without reading every file.
pub fn any(home: &Path) -> bool {
    let mut files = Vec::new();
    rollouts(&home.join("sessions"), 0, &mut files);
    files.sort();
    files.iter().rev().any(|p| head(p).is_some())
}

fn title(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= TITLE_CHARS {
        return one;
    }
    format!("{}…", one.chars().take(TITLE_CHARS - 1).collect::<String>())
}

/// A person's own chat → the folder it ran in and the first thing they said.
/// None for anything else: a script's run, a subagent's, one nobody spoke in.
fn head(path: &Path) -> Option<(String, String)> {
    let mut lines = open(path).ok()?.take(HEAD_BYTES);
    let (mut cwd, mut meta, mut buf) = (String::new(), false, Vec::new());
    loop {
        buf.clear();
        if lines.read_until(b'\n', &mut buf).ok()? == 0 {
            return None;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else { continue };
        let p = &v["payload"];
        if v["type"] == "session_meta" && !meta {
            meta = true;
            if !persons(p) {
                return None;
            }
            cwd = p["cwd"].as_str().unwrap_or("").to_string();
        }
        if let Some(said) = person_said(&v) {
            let said = clean(&said.0);
            if !said.is_empty() {
                return Some((cwd, said));
            }
        }
    }
}

/// `source` is `cli`, `vscode` (the app and the extensions), … for a person;
/// `exec` for a script, an object for a subagent. The oldest files say nothing.
fn persons(meta: &Value) -> bool {
    let who = meta["originator"].as_str().unwrap_or("").to_lowercase();
    if who.contains("exec") || who.contains("mafold") {
        return false;
    }
    match &meta["source"] {
        Value::Null => true,
        Value::String(s) => !matches!(s.as_str(), "exec" | "mcp" | "unknown"),
        _ => false,
    }
}

/// What the person said on this line, in any of the three vintages, and its
/// pictures. Codex files its own notes to the model (the folder, AGENTS.md)
/// under the same role; those are not theirs.
fn person_said(v: &Value) -> Option<(String, Vec<Picture>)> {
    let p = &v["payload"];
    match (v["type"].as_str()?, p["type"].as_str()?) {
        ("event_msg", "item_completed") if p["item"]["type"] == "UserMessage" => Some(parts(&p["item"]["content"])),
        ("event_msg", "user_message") => {
            let pics = p["images"].as_array().into_iter().flatten().filter_map(picture).collect();
            Some((p["message"].as_str()?.to_string(), pics))
        }
        ("response_item", "message") if p["role"] == "user" => {
            let (text, pics) = parts(&p["content"]);
            let t = text.trim_start();
            (!t.starts_with('<') && !t.starts_with("# AGENTS.md")).then_some((text, pics))
        }
        _ => None,
    }
}

fn parts(content: &Value) -> (String, Vec<Picture>) {
    if let Some(s) = content.as_str() {
        return (s.to_string(), vec![]);
    }
    let (mut text, mut pics) = (String::new(), Vec::new());
    for x in content.as_array().into_iter().flatten() {
        if let Some(t) = x["text"].as_str() {
            text.push_str(t);
        } else {
            pics.extend(picture(x));
        }
    }
    (text, pics)
}

fn picture(x: &Value) -> Option<Picture> {
    if let Some(p) = x["path"].as_str() {
        return Some(Picture::Path(PathBuf::from(p)));
    }
    let url = x.as_str().or_else(|| x["image_url"].as_str()).or_else(|| x["image_url"]["url"].as_str()).or_else(|| x["url"].as_str())?;
    let (head, data) = url.split_once(',')?;
    if !head.starts_with("data:image/") {
        return None;
    }
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.decode(data).ok().map(Picture::Bytes)
}

/// The person's words out of what Codex sent for them: the app and the
/// extensions put the open files in front, under a heading of their own.
fn clean(s: &str) -> String {
    let s = s.rsplit_once("## My request for Codex:").map_or(s, |(_, t)| t);
    typed(unescape(s).trim())
}

/// Claude Code's line for a turn the person stopped.
const INTERRUPTED: &str = "[Request interrupted by user";

/// A chat Codex took over from Claude Code carries that tool's own lines as if
/// the person had said them. A command they ran reads as they typed it; what
/// the tool told the model is nobody's words.
fn typed(s: &str) -> String {
    let of = |tag: &str| Some(s.split_once(&format!("<{tag}>"))?.1.split_once(&format!("</{tag}>"))?.0.trim());
    if s.starts_with("<command-name>") || s.starts_with("<command-message>") {
        if let Some(name) = of("command-name") {
            return format!("{name} {}", of("command-args").unwrap_or("")).trim().to_string();
        }
    }
    if s.starts_with("<bash-input>") {
        return of("bash-input").map(|c| format!("!{c}")).unwrap_or_default();
    }
    let told = ["<task-notification>", "<local-command-", "<bash-stdout>", "<bash-stderr>", INTERRUPTED, "[Image: "];
    if told.iter().any(|t| s.starts_with(t)) {
        return String::new();
    }
    // A reminder is put in front of real words as often as it stands alone.
    match s.strip_prefix("<system-reminder>").and_then(|r| r.split_once("</system-reminder>")) {
        Some((_, rest)) => typed(rest.trim()),
        None => s.to_string(),
    }
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    ["&#x20;", "&nbsp;"].iter().fold(s.to_string(), |s, e| s.replace(e, " "))
        .replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&#39;", "'").replace("&amp;", "&")
}

// ── a chat, turn by turn ────────────────────────────────────────────────────

/// A line that matters, with where it came from: what a turn holds twice (a
/// command as an item and as the model's call) is told apart when it ends.
enum Mark {
    Item(Step),
    Command(Step),
    Patch(Step),
    Call { id: String, name: String, args: Value, raw: String },
    /// An `agent_message` event or a plain assistant message.
    Event(String),
    Message(String),
}

#[derive(Default)]
struct Open {
    turn: Turn,
    marks: Vec<Mark>,
    outs: HashMap<String, String>,
    /// Said through items: the same words also come as events and messages.
    items: bool,
    events: bool,
    started: bool,
}

/// The chat in `path`. `now`: unix seconds, to know one still being written.
pub fn read(path: &Path, now: u64) -> Result<Vec<Turn>> {
    let mut r = open(path)?;
    let live = now.saturating_sub(modified(path).max(0) as u64) < LIVE_SECS;
    let (mut turns, mut cur, mut buf) = (Vec::new(), Open::default(), Vec::new());
    // Lets a chat without turn marks (the first vintage) end one at the next
    // thing the person says.
    let mut marked = false;
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf).with_context(|| format!("reading {}", path.display()))? == 0 {
            break;
        }
        // A line cut off by a crash, or a kind too new to know, is one line lost.
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else { continue };
        let at = v["timestamp"].as_str().unwrap_or("");
        let (top, p) = (v["type"].as_str().unwrap_or(""), &v["payload"]);
        let kind = p["type"].as_str().unwrap_or("");
        match (top, kind) {
            ("event_msg", "task_started" | "turn_started") => {
                marked = true;
                close(&mut cur, &mut turns, None);
                cur.started = true;
            }
            ("event_msg", "task_complete" | "turn_complete" | "turn_aborted") => {
                cur.turn.ended_at = at.to_string();
                cur.turn.took_ms = p["duration_ms"].as_f64();
                close(&mut cur, &mut turns, Some(kind == "turn_aborted"));
            }
            _ => {
                if let Some((text, pics)) = person_said(&v) {
                    let vintage = (kind == "item_completed", kind == "user_message");
                    person(&mut cur, &mut turns, text, pics, at, vintage, marked);
                } else {
                    agent(&mut cur, top, kind, p);
                }
                if !at.is_empty() && !cur.turn.asked_at.is_empty() {
                    cur.turn.ended_at = at.to_string();
                }
            }
        }
    }
    // Never closed: Codex was killed mid-turn, or it is at it right now.
    if !(live && cur.started) {
        let stopped = marked || cur.turn.stopped;
        close(&mut cur, &mut turns, Some(stopped));
    }
    Ok(turns)
}

fn person(cur: &mut Open, turns: &mut Vec<Turn>, text: String, pics: Vec<Picture>, at: &str, vintage: (bool, bool), marked: bool) {
    let (item, event) = vintage;
    // The same words in an older shape: said once is enough.
    if (!item && cur.items) || (!item && !event && cur.events) {
        return;
    }
    if let Some(answers) = answered(&text) {
        for (q, a) in answers {
            let open = cur.marks.iter_mut().rev().find_map(|m| match m {
                Mark::Item(Step::Asked { question, answer, .. }) if answer.is_none() && (question.contains(q.trim()) || q.contains(question.as_str())) => Some(answer),
                _ => None,
            });
            match open {
                Some(slot) => *slot = Some(a),
                None => cur.marks.push(Mark::Item(Step::Asked { question: q, options: vec![], answer: Some(a) })),
            }
        }
        return;
    }
    cur.turn.stopped |= text.trim_start().starts_with(INTERRUPTED);
    let raw = !text.trim().is_empty();
    let text = clean(&text);
    // Only the tool talking: the turn it landed in goes on.
    if raw && text.is_empty() && pics.is_empty() {
        return;
    }
    // The vintage a turn is in is known by its first line: words already taken
    // from an older shape give way to the item that says them again.
    if (item && !cur.items && cur.turn.said == text) || (event && !cur.events && !cur.items && cur.turn.said == text) {
        cur.items |= item;
        cur.events |= event;
        if cur.turn.pictures.is_empty() {
            cur.turn.pictures = pics;
        }
        return;
    }
    if !marked && !cur.turn.asked_at.is_empty() {
        let stopped = cur.turn.stopped;
        close(cur, turns, Some(stopped));
    }
    cur.items |= item;
    cur.events |= event;
    if cur.turn.asked_at.is_empty() {
        cur.turn.asked_at = at.to_string();
        cur.turn.said = text;
        cur.turn.pictures = pics;
    } else if cur.marks.is_empty() {
        cur.turn.said = [std::mem::take(&mut cur.turn.said), text].join("\n\n").trim().to_string();
        cur.turn.pictures.extend(pics);
    } else if !text.is_empty() {
        cur.marks.push(Mark::Item(Step::Steer(text)));
    }
}

/// `<send_user_message_question_reply>[{question, answer}]</…>`: the person
/// answered a question instead of saying something new.
fn answered(text: &str) -> Option<Vec<(String, String)>> {
    let t = unescape(text);
    let body = t.split_once("<send_user_message_question_reply>")?.1.split_once("</send_user_message_question_reply>")?.0;
    let v: Value = serde_json::from_str(body.trim()).ok()?;
    Some(v.as_array()?.iter().filter_map(|x| Some((x["question"].as_str()?.to_string(), x["answer"].as_str()?.to_string()))).collect())
}

fn agent(cur: &mut Open, top: &str, kind: &str, p: &Value) {
    match (top, kind) {
        ("event_msg", "item_completed") => {
            let it = &p["item"];
            let of = |k: &str| it[k].as_str().unwrap_or("").to_string();
            match it["type"].as_str().unwrap_or("") {
                "AgentMessage" => {
                    cur.items = true;
                    let qs: Vec<&Value> = it["questions"].as_array().into_iter().flatten().collect();
                    if qs.is_empty() {
                        cur.marks.push(Mark::Item(Step::Say(parts(&it["content"]).0)));
                    }
                    for q in qs {
                        let options = q["options"].as_array().into_iter().flatten().filter_map(|o| o.as_str().or_else(|| o["label"].as_str())).map(str::to_string).collect();
                        let question = q["title"].as_str().or_else(|| q["question"].as_str()).unwrap_or("").to_string();
                        cur.marks.push(Mark::Item(Step::Asked { question, options, answer: None }));
                    }
                }
                "CommandExecution" => {
                    let cmd = match &it["command"] {
                        Value::Array(a) => a.last().and_then(Value::as_str).unwrap_or("").to_string(),
                        c => c.as_str().unwrap_or("").to_string(),
                    };
                    let out = it["aggregated_output"].as_str().or_else(|| it["stdout"].as_str()).unwrap_or("");
                    cur.marks.push(Mark::Command(ran(cmd, out, it["exit_code"].as_i64())));
                }
                "FileChange" => {
                    for (file, c) in it["changes"].as_object().into_iter().flatten() {
                        let input = match c["unified_diff"].as_str() {
                            Some(d) => json!({ "file_path": file, "unified_diff": d }),
                            None if c["type"] == "delete" => json!({ "file_path": file, "old_string": c["content"] }),
                            None => json!({ "file_path": file, "new_string": c["content"] }),
                        };
                        cur.marks.push(Mark::Patch(Step::Did { name: "apply_patch".into(), input, out: None }));
                    }
                }
                "WebSearch" => cur.marks.push(Mark::Item(web(&of("query")))),
                "Extension" if it["kind"] == "web.search" => cur.marks.push(Mark::Item(web(&of("query")))),
                "McpToolCall" => {
                    let detail = it["arguments"]["title"].as_str().map(str::to_string).unwrap_or_else(|| brief(&it["arguments"]));
                    let out = parts(&it["result"]["content"]).0;
                    let name = format!("{} {}", of("server"), of("tool")).trim().to_string();
                    cur.marks.push(Mark::Item(Step::Did { name, input: json!({ "detail": detail }), out: Some(ends(&out)) }));
                }
                _ => {}
            }
        }
        ("event_msg", "agent_message") => {
            cur.events = true;
            cur.marks.push(Mark::Event(p["message"].as_str().unwrap_or("").to_string()));
        }
        ("response_item", "message") if p["role"] == "assistant" => cur.marks.push(Mark::Message(parts(&p["content"]).0)),
        ("response_item", "function_call" | "custom_tool_call" | "local_shell_call") => {
            let raw = p["arguments"].as_str().or_else(|| p["input"].as_str()).unwrap_or("").to_string();
            let args = if kind == "local_shell_call" { p["action"].clone() } else { serde_json::from_str(&raw).unwrap_or(Value::Null) };
            let name = p["name"].as_str().unwrap_or(if kind == "local_shell_call" { "shell" } else { "" }).to_string();
            cur.marks.push(Mark::Call { id: p["call_id"].as_str().unwrap_or("").to_string(), name, args, raw });
        }
        ("response_item", k) if k.ends_with("_call_output") => {
            if let Some(id) = p["call_id"].as_str() {
                cur.outs.insert(id.to_string(), printed(&p["output"]));
            }
        }
        _ => {}
    }
}

fn web(query: &str) -> Step {
    let q = query.trim_end_matches(" ...").trim();
    Step::Did { name: "WebSearch".into(), input: json!({ "query": q }), out: None }
}

fn ran(command: String, out: &str, exit: Option<i64>) -> Step {
    let mut out = ends(out.trim_end());
    if let Some(code) = exit.filter(|c| *c != 0) {
        out = format!("{out}\n(exit {code})").trim_start().to_string();
    }
    Step::Did { name: "Bash".into(), input: json!({ "command": command }), out: Some(out) }
}

/// One output, at most this long. Past it the middle goes: the start says what
/// ran, the end how it ended.
const MAX_OUTPUT: usize = 400 * 1024;

pub fn ends(s: &str) -> String {
    if s.len() <= MAX_OUTPUT {
        return s.to_string();
    }
    let (mut a, mut b) = (MAX_OUTPUT / 2, s.len() - MAX_OUTPUT / 2);
    while !s.is_char_boundary(a) {
        a -= 1;
    }
    while !s.is_char_boundary(b) {
        b += 1;
    }
    format!("{}\n… ({} lines left out)\n{}", &s[..a], s[a..b].lines().count(), &s[b..])
}

/// A tool's arguments in a few words, for one with no row of its own.
fn brief(args: &Value) -> String {
    let s = match args {
        Value::Null => String::new(),
        Value::Object(o) if o.len() == 1 => o.values().next().map(|v| v.as_str().map_or_else(|| v.to_string(), str::to_string)).unwrap_or_default(),
        v => v.to_string(),
    };
    title(&s)
}

/// What a call answered, out of the shapes it was filed in: a string, a JSON
/// string with an `output`, a list of texts.
fn printed(o: &Value) -> String {
    if let Some(s) = o.as_str() {
        if let Ok(Value::Object(m)) = serde_json::from_str::<Value>(s) {
            if let Some(out) = m.get("output").and_then(Value::as_str) {
                return out.to_string();
            }
        }
        return s.to_string();
    }
    match o {
        Value::Array(_) => parts(o).0,
        v => v["output"].as_str().or_else(|| v["content"].as_str()).unwrap_or("").to_string(),
    }
}

/// `… Process exited with code 1 … Output:\n<what it printed>`.
fn split_exit(s: &str) -> (&str, Option<i64>) {
    let Some(i) = s.find("Output:\n").filter(|i| *i == 0 || s.as_bytes()[i - 1] == b'\n') else { return (s, None) };
    let (head, out) = (&s[..i], &s[i + "Output:\n".len()..]);
    let code = ["exited with code ", "Exit code: "].iter().find_map(|k| {
        let t = &head[head.find(k)? + k.len()..];
        t[..t.find(|c: char| !c.is_ascii_digit()).unwrap_or(t.len())].parse().ok()
    });
    (out, code)
}

/// The command in a call, however that vintage passed it: `cmd`, `command`
/// (whole, or as argv), or a line of JavaScript around `exec_command`.
fn command(name: &str, args: &Value, raw: &str) -> Option<String> {
    let argv = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => a.last().and_then(Value::as_str).map(str::to_string),
        _ => None,
    };
    match name {
        "exec_command" | "shell" | "shell_command" | "local_shell" => argv(&args["cmd"]).or_else(|| argv(&args["command"])),
        "exec" => {
            let at = raw.find("exec_command")?;
            let rest = &raw[at..];
            let i = rest.find("cmd")?;
            let q = rest[i..].find(['"', '\'', '`'])? + i;
            let quote = rest[q..].chars().next()?;
            let (mut out, mut esc) = (String::new(), false);
            for c in rest[q + 1..].chars() {
                match (esc, c) {
                    (true, 'n') => out.push('\n'),
                    (true, 't') => out.push('\t'),
                    (true, c) => out.push(c),
                    (false, '\\') => {
                        esc = true;
                        continue;
                    }
                    (false, c) if c == quote => return Some(out),
                    (false, c) => out.push(c),
                }
                esc = false;
            }
            None
        }
        _ => None,
    }
}

/// `*** Begin Patch` … → one step per file it touched.
fn patches(raw: &str) -> Vec<Step> {
    let mut out: Vec<(String, String)> = Vec::new();
    for l in raw.lines() {
        let file = ["*** Update File: ", "*** Add File: ", "*** Delete File: "].iter().find_map(|k| l.strip_prefix(k));
        if let Some(f) = file {
            out.push((f.trim().to_string(), String::new()));
        } else if let Some((_, d)) = out.last_mut().filter(|_| !l.starts_with("***")) {
            d.push_str(l);
            d.push('\n');
        }
    }
    out.into_iter().map(|(f, d)| Step::Did { name: "apply_patch".into(), input: json!({ "file_path": f, "unified_diff": d }), out: None }).collect()
}

/// End the turn: settle what it holds twice, and keep it if anyone said
/// anything in it. `stopped`: how it ended, when the file says.
fn close(cur: &mut Open, turns: &mut Vec<Turn>, stopped: Option<bool>) {
    let Open { mut turn, marks, outs, items, events, .. } = std::mem::take(cur);
    let has = |f: fn(&Mark) -> bool| marks.iter().any(f);
    let commands = has(|m| matches!(m, Mark::Command(_)));
    let patched = has(|m| matches!(m, Mark::Patch(_)));
    for m in marks {
        match m {
            Mark::Item(s) | Mark::Command(s) | Mark::Patch(s) => turn.steps.push(s),
            Mark::Event(t) if !items => turn.steps.push(Step::Say(t)),
            Mark::Message(t) if !items && !events => turn.steps.push(Step::Say(t)),
            Mark::Event(_) | Mark::Message(_) => {}
            Mark::Call { id, name, args, raw } => {
                let out = outs.get(&id).map(String::as_str).unwrap_or("");
                if name == "apply_patch" || raw.contains("*** Begin Patch") {
                    if !patched {
                        let raw = args["input"].as_str().or_else(|| args["patch"].as_str()).unwrap_or(&raw);
                        turn.steps.extend(patches(raw));
                    }
                } else if matches!(name.as_str(), "exec_command" | "shell" | "shell_command" | "local_shell" | "exec") {
                    if let Some(c) = command(&name, &args, &raw).filter(|_| !commands) {
                        let (out, code) = split_exit(out);
                        turn.steps.push(ran(c, out, code));
                    }
                } else if name == "update_plan" {
                    let todos: Vec<Value> = args["plan"].as_array().into_iter().flatten().map(|s| json!({ "content": s["step"], "status": s["status"] })).collect();
                    if !todos.is_empty() {
                        turn.steps.push(Step::Did { name: "TodoWrite".into(), input: json!({ "todos": todos }), out: None });
                    }
                } else if name == "view_image" {
                    turn.steps.push(Step::Did { name: "Read".into(), input: json!({ "file_path": args["path"] }), out: None });
                }
                // The rest is Codex talking to itself (waiting on a command,
                // typing into one, asking — which comes as an item).
            }
        }
    }
    turn.steps.retain(|s| !matches!(s, Step::Say(t) if t.trim().is_empty()));
    if turn.said.is_empty() && turn.pictures.is_empty() && turn.steps.is_empty() {
        return;
    }
    if turn.asked_at.is_empty() {
        turn.asked_at = turn.ended_at.clone();
    }
    turn.stopped |= stopped.unwrap_or(true);
    // Filed twice at once, the second time with all of it: one thing said.
    let again = |t: &mut Turn| {
        t.steps.is_empty() && !t.said.is_empty() && turn.said.starts_with(&t.said) && secs(&turn.asked_at).zip(secs(&t.asked_at)).is_some_and(|(b, a)| (0..=2).contains(&(b - a)))
    };
    if let Some(t) = turns.pop_if(again) {
        turn.pictures.splice(0..0, t.pictures);
    }
    turn.n = turns.len();
    turns.push(turn);
}

#[cfg(test)]
#[path = "codex_tests.rs"]
pub(crate) mod tests;
