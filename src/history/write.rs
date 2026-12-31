//! A turn read out of another tool, as the two messages it becomes here: what
//! the person said, and the agent's reply as Mafold draws one, through the same
//! [`Transcript`] a live reply goes through.
//!
//! A step's card holds the start of what it printed; all of it goes in one file
//! beside the message (a JSON list, one text per step), which opening the step
//! reads. So a reply of three hundred commands is still a message.

use std::path::{Path, PathBuf};

use mafold_transcript::event::AgentEvent;
use mafold_transcript::render::diff_lines;
use mafold_transcript::transcript::Transcript;
use mafold_transcript::RunStats;
use serde_json::{json, Value};

use super::codex::{ends, Picture, Step, Turn};
use crate::conceal::Concealer;

/// Where the reply's file goes while it isn't uploaded yet.
const FILE: &str = "\u{1}file\u{1}";
/// What one message may hold (the server takes 256 KB).
const MAX_REPLY: usize = 200 * 1024;
/// What of that is talk. A reply that says more goes on in the next message.
const MAX_TALK: usize = 140 * 1024;
/// What a card shows of an output: `render`'s own caps, met before it cuts.
const OUT_LINES: usize = 20;
const OUT_CHARS: usize = 3_500;
const DIFF_LINES: usize = 24;
/// The server takes ten files on a message.
const MAX_PICTURES: usize = 10;

pub struct Written {
    pub said: String,
    pub said_pictures: Vec<Picture>,
    pub reply: String,
    pub reply_pictures: Vec<Picture>,
    /// The file the reply's steps point into, when one of them needs it.
    pub outputs: Vec<String>,
}

impl Written {
    /// The reply once its file is up as `id`.
    pub fn reply_with(&self, id: Option<&str>) -> String {
        self.reply.replace(FILE, id.unwrap_or(""))
    }
}

/// A turn as the replies it takes: one, but for the rare one that talks past
/// what a message holds. The later ones are only the agent going on, and the
/// last has the time it took.
pub fn pieces(turn: Turn) -> Vec<Turn> {
    let talk = |s: &Step| match s {
        Step::Say(t) | Step::Steer(t) => t.len(),
        Step::Asked { question, options, answer } => question.len() + options.iter().map(String::len).sum::<usize>() + answer.as_ref().map_or(0, String::len),
        Step::Did { .. } => 0,
    };
    if turn.steps.iter().map(talk).sum::<usize>() <= MAX_TALK {
        return vec![turn];
    }
    let (mut parts, mut used) = (vec![Vec::new()], 0);
    for s in turn.steps.iter().cloned().flat_map(shorter) {
        let n = talk(&s);
        if used > 0 && used + n > MAX_TALK {
            parts.push(Vec::new());
            used = 0;
        }
        used += n;
        parts.last_mut().unwrap().push(s);
    }
    let last = parts.len() - 1;
    let piece = |(i, steps): (usize, Vec<Step>)| Turn {
        said: if i == 0 { turn.said.clone() } else { String::new() },
        pictures: if i == 0 { turn.pictures.clone() } else { vec![] },
        steps,
        stopped: turn.stopped || i < last,
        took_ms: turn.took_ms.filter(|_| i == last),
        ..turn.clone()
    };
    parts.into_iter().enumerate().map(piece).collect()
}

/// One thing said, too long for a message by itself, cut between paragraphs,
/// or between lines.
fn shorter(s: Step) -> Vec<Step> {
    let Step::Say(t) = &s else { return vec![s] };
    let (mut rest, mut out) = (t.as_str(), Vec::new());
    while rest.len() > MAX_TALK {
        let head = start(rest, MAX_TALK);
        let at = ["\n\n", "\n"].iter().find_map(|gap| head.rfind(gap).filter(|i| *i > 0)).unwrap_or(head.len());
        out.push(Step::Say(rest[..at].to_string()));
        rest = &rest[at..];
    }
    out.push(Step::Say(rest.to_string()));
    out
}

/// `secrets`: the values this computer holds; `cwd`: the folder the chat ran in.
pub fn write(turn: &Turn, cwd: &str, secrets: &[String]) -> Written {
    let hide = |s: &str| crate::diagnose::mask_secrets(&Concealer::mask_text(s, secrets));
    let mut said_pictures = turn.pictures.clone();
    said_pictures.truncate(MAX_PICTURES);
    let mut reply_pictures = Vec::new();
    let steps: Vec<Step> = turn
        .steps
        .iter()
        .map(|s| match s {
            Step::Say(t) => Step::Say(prose(&hide(t), cwd, &mut reply_pictures)),
            Step::Steer(t) => Step::Steer(hide(t)),
            Step::Asked { question, options, answer } => Step::Asked {
                question: hide(question),
                options: options.iter().map(|o| hide(o)).collect(),
                answer: answer.as_deref().map(hide),
            },
            Step::Did { name, input, out } => {
                let mut input = input.clone();
                hide_in(&mut input, &hide);
                if let Some(f) = input["file_path"].as_str() {
                    input["file_path"] = json!(near(f, cwd));
                }
                Step::Did { name: name.clone(), input, out: out.as_deref().map(|o| hide(&no_colours(o))) }
            }
        })
        .collect();
    reply_pictures.truncate(MAX_PICTURES);

    // The longest previews that fit, and none at all before a step is left out.
    let mut chars = OUT_CHARS;
    let (reply, outputs) = loop {
        let (reply, outputs) = draw(turn, &steps, chars);
        if reply.len() <= MAX_REPLY {
            break (reply, outputs);
        }
        if chars == 0 {
            let steps = fewer(steps, reply.len());
            break draw(turn, &steps, 0);
        }
        chars = if chars < 100 { 0 } else { chars / 3 };
    };
    let mut said = hide(&turn.said);
    if said.len() > MAX_REPLY {
        let kept = start(&said, MAX_REPLY);
        said = format!("{kept}\n… (+{} more lines)", said[kept.len()..].lines().count());
    }
    Written { said, said_pictures, reply, reply_pictures, outputs }
}

/// A run too long for one message even bare: its first and last steps stay,
/// with everything it said.
fn fewer(steps: Vec<Step>, len: usize) -> Vec<Step> {
    let did = steps.iter().filter(|s| matches!(s, Step::Did { .. })).count();
    let talk: usize = steps.iter().map(|s| if let Step::Say(t) | Step::Steer(t) = s { t.len() } else { 0 }).sum();
    let keep = did * MAX_REPLY.saturating_sub(talk) / len.saturating_sub(talk).max(1) * 9 / 10;
    let (head, tail) = (keep / 2, did - keep / 2);
    let (mut i, mut said) = (0, false);
    let mut out = Vec::new();
    for s in steps {
        if matches!(s, Step::Did { .. }) {
            i += 1;
            if i > head && i <= tail {
                if !said {
                    said = true;
                    out.push(Step::Did { name: "…".into(), input: json!({ "detail": format!("{} more steps", tail - head) }), out: None });
                }
                continue;
            }
        }
        out.push(s);
    }
    out
}

fn draw(turn: &Turn, steps: &[Step], chars: usize) -> (String, Vec<String>) {
    let mut tx = Transcript::new();
    tx.set_brain(true);
    let mut outputs: Vec<String> = Vec::new();
    for (i, s) in steps.iter().enumerate() {
        match s {
            Step::Say(t) => {
                tx.push(&AgentEvent::Text(format!("\n\n{}\n\n", t.replace("{%", "{ %"))));
            }
            Step::Steer(t) => {
                tx.push(&AgentEvent::Steered(t.clone()));
            }
            Step::Asked { question, options, answer: Some(a) } if !options.is_empty() => {
                let options: Vec<Value> = options.iter().map(|o| json!({ "label": o, "description": "" })).collect();
                tx.push(&AgentEvent::ToolCall {
                    id: format!("q{i}"),
                    name: "AskUserQuestion".into(),
                    input: json!({ "questions": [{ "header": "", "question": question, "options": options }] }),
                });
                tx.push(&AgentEvent::AskAnswered(a.clone()));
            }
            Step::Asked { question, options, answer } => {
                let list: String = options.iter().map(|o| format!("\n- {o}")).collect();
                tx.push(&AgentEvent::Text(format!("\n\n{}\n\n", format!("{question}\n{list}").trim().replace("{%", "{ %"))));
                if let Some(a) = answer {
                    tx.push(&AgentEvent::Steered(a.clone()));
                }
            }
            Step::Did { name, input, out } => {
                let id = format!("s{i}");
                let mut input = input.clone();
                let mut whole = None;
                if let Some(d) = input["unified_diff"].as_str().map(diff_lines) {
                    if d.lines().count() > DIFF_LINES || d.len() > OUT_CHARS {
                        whole = Some(d);
                    }
                } else if let Some(t) = ["new_string", "old_string"].iter().find_map(|k| input[*k].as_str()) {
                    if t.lines().count() > DIFF_LINES || t.len() > OUT_CHARS {
                        let sign = if input["new_string"].is_string() { '+' } else { '-' };
                        whole = Some(t.lines().map(|l| format!("{sign}{l}\n")).collect());
                    }
                }
                // A command as long as a file is read in the file too.
                if let Some(c) = input["command"].as_str().filter(|c| c.len() > 2_000) {
                    input["command"] = json!(format!("{}…", start(c, 2_000)));
                }
                tx.push(&AgentEvent::ToolCall { id: id.clone(), name: name.clone(), input });
                let mut shown = out.clone();
                if let Some(o) = out {
                    let few = cut(o, chars);
                    if few.len() < o.len() {
                        whole = Some(o.clone());
                        shown = Some(few);
                    }
                }
                if let Some(all) = whole {
                    tx.whole(&id, &format!("{FILE}#{}", outputs.len()));
                    outputs.push(ends(&all));
                }
                if let Some(text) = shown {
                    tx.push(&AgentEvent::ToolResult { id, text });
                }
            }
        }
    }
    if !turn.stopped {
        if turn.took_ms.is_some() {
            tx.push(&AgentEvent::Stats(RunStats { duration_ms: turn.took_ms, ..Default::default() }));
        }
        tx.push(&AgentEvent::Done { duration_ms: turn.took_ms, cost_usd: None, tokens: None });
    }
    (tx.finish_folded().trim().to_string(), outputs)
}

/// The first lines of an output, and how many are left, said the way the
/// renderer says it.
fn cut(o: &str, chars: usize) -> String {
    let lines: Vec<&str> = o.lines().collect();
    let (mut kept, mut used) = (0, 0);
    // One line is left for saying how many more there are.
    while kept < lines.len() && kept < OUT_LINES - 1 && used + lines[kept].len() < chars {
        used += lines[kept].len() + 1;
        kept += 1;
    }
    if kept + 1 >= lines.len() && o.len() <= chars {
        return o.to_string();
    }
    let mut out = lines[..kept].join("\n");
    if kept == 0 && chars > 0 {
        out = start(lines.first().unwrap_or(&""), chars.min(400)).to_string();
        kept = 1;
    }
    let left = lines.len() - kept;
    if left > 0 {
        out = format!("{out}\n… (+{left} more lines)").trim_start().to_string();
    } else {
        out.push('…');
    }
    out
}

/// `s` up to `max` bytes, never through a character.
fn start(s: &str, max: usize) -> &str {
    let mut i = max.min(s.len());
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    &s[..i]
}

fn hide_in(v: &mut Value, hide: &dyn Fn(&str) -> String) {
    match v {
        Value::String(s) => *s = hide(s),
        Value::Array(a) => a.iter_mut().for_each(|x| hide_in(x, hide)),
        Value::Object(o) => o.values_mut().for_each(|x| hide_in(x, hide)),
        _ => {}
    }
}

/// Terminal colours are a terminal's.
fn no_colours(s: &str) -> String {
    static ESC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]|\r").unwrap());
    if !s.contains(['\x1b', '\r']) {
        return s.to_string();
    }
    ESC.replace_all(s, "").into_owned()
}

/// A path as it reads from the chat's own folder.
fn near(path: &str, cwd: &str) -> String {
    let rest = |base: &str| path.strip_prefix(base).and_then(|r| r.strip_prefix(['/', '\\'])).map(str::to_string);
    if let Some(p) = Some(cwd).filter(|c| !c.is_empty()).and_then(rest) {
        return p;
    }
    match crate::platform::home_dir().and_then(|h| rest(&h.to_string_lossy())) {
        Some(p) => format!("~/{p}"),
        None => path.to_string(),
    }
}

/// What Codex wrote, for a reader who isn't at that computer: a picture on the
/// disk goes along as the message's own, a file there is a name instead of a
/// link that opens nothing, and the app's own `::git-…{}` lines go.
fn prose(s: &str, cwd: &str, pictures: &mut Vec<Picture>) -> String {
    static LINK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(!?)\[([^\]]*)\]\(<?((?:/|~/|[A-Za-z]:[\\/])[^)>]*)>?\)").unwrap());
    static APP: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"(?m)^::[a-z][a-z-]*\{.*\}[ \t]*$").unwrap());
    static GAPS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"\n{3,}").unwrap());
    let s = APP.replace_all(s, "");
    let s = LINK.replace_all(&s, |c: &regex::Captures| {
        let (path, line) = match c[3].rsplit_once(':') {
            Some((p, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => (p, Some(n)),
            _ => (&c[3], None),
        };
        if &c[1] == "!" {
            let p = PathBuf::from(path);
            if p.is_file() {
                pictures.push(Picture::Path(p));
                return String::new();
            }
        }
        let name = c[2].replace('`', "");
        let name = if name.trim().is_empty() { near(path, cwd) } else { name };
        match line.filter(|n| !name.ends_with(&format!(":{n}"))) {
            Some(n) => format!("`{name}:{n}`"),
            None => format!("`{name}`"),
        }
    });
    GAPS.replace_all(&s, "\n\n").trim().to_string()
}

/// Is this a picture we can send? A path a chat named may be anything by now.
pub fn is_picture(p: &Path) -> bool {
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp" | "heic") && p.is_file()
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
